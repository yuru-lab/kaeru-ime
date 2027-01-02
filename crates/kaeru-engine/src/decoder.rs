//! Pure Rust v2 Conversion & Prediction Engine (`Explorer` + `CharLm`) with `ResidentEngine`
//! lifecycle (`Disabled | Dormant | Loaded | Failed`) and shared read-only mmap lexicons.
use crate::candidate_pool::{CandidateLayer, CandidatePool, RepairEvidence};
use crate::conversion_fsm::{ConversionPipelineFsm, ConversionTrace};
use crate::english::EnglishAssist;
use crate::lattice::LatticeBuilder;
use crate::lexicon::{is_noisy_lexicon_surface, KanjiReadingsTable, LexiconProvider, VocabTrie};
use crate::neural::{
    DecodeMode, InferenceGate, NeuralAssets, NeuralEngine, NeuralError, NeuralLexicons,
    RepairEvidence as NeuralRepairEvidence, ResidentState, DEFAULT_W_RIGHT,
};
use crate::personal::PersonalIndex;
use crate::segmenter::is_noun_particle;
use crate::tankanji::TankanjiIndex;
use crate::typo::{normalize_hiragana, to_katakana, EditKind};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DecoderMode {
    /// Full Explorer + CharLM lattice beam decoding (explicit Space / ambiguous / context).
    #[default]
    NeuralBeam,
    /// Fast 2-stage skip-gate decoding (live preedit / rapid typing).
    NeuralFast,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Completion {
    pub text: String,
    pub mean_log_prob: f32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConvertRequest {
    pub reading: String,
    pub left_context: String,
    /// Optional raw ASCII keystrokes captured before romaji-to-kana conversion (e.g. `"typo"`, `"ime"`),
    /// enabling seamless bilingual English / acronym recovery in Hiragana mode without switching IME mode.
    pub raw_ascii: String,
    pub private: bool,
    pub max_candidates: usize,
    pub budget_ms: u32,
    pub allow_typos: bool,
}

impl Default for ConvertRequest {
    fn default() -> Self {
        Self {
            reading: String::new(),
            left_context: String::new(),
            raw_ascii: String::new(),
            private: false,
            max_candidates: 10,
            budget_ms: 250,
            allow_typos: true,
        }
    }
}

#[derive(Clone, Debug)]
pub struct PredictRequest {
    pub prefix_reading: String,
    pub left_context: String,
    pub private: bool,
    pub limit: usize,
    pub budget_ms: u32,
}

#[derive(Clone, Debug, Serialize)]
pub struct CandidateItem {
    pub text: String,
    pub source: String,
    pub score: f32,
    pub edit_kind: EditKind,
    pub reading_verified: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct ConvertResult {
    pub candidates: Vec<CandidateItem>,
    pub elapsed_us: u64,
    pub mode: DecoderMode,
    pub trace: ConversionTrace,
    /// Top-two exact surface log-likelihood gap per reading character, clipped to [0, 1].
    #[serde(skip)]
    pub confidence: f32,
}

#[derive(Clone, Debug, Serialize)]
pub struct PredictResult {
    pub candidates: Vec<CandidateItem>,
    pub elapsed_us: u64,
}

/// Result of post-commit retroactive context verification (`before + candidate + right_context`).
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct RetroactiveFix {
    pub reading: String,
    pub old_surface: String,
    pub new_surface: String,
    pub margin_nats: f32,
}

#[derive(Clone, Debug, Default)]
pub struct EngineConfig {
    pub mode: DecoderMode,
    /// Optional style/domain tag preserved in user config.
    pub conversion_profile: String,
    /// Per-plugin ON/OFF flags for deterministic rewriters (date/weekday, calc, symbols, epoch, uuid, base).
    pub rewriters: crate::rewriters::RewriterConfig,
    /// Worker thread count for large Q8 matmuls (`0` = auto, `1` = single-threaded, `2` / `4`).
    pub cpu_threads: usize,
}

/// Resident Pure Rust v2 conversion & prediction engine.
/// Shares read-only mmap lexicons (`Arc<LexicalPredictor<VocabTrie>>`, `Arc<NeuralLexicons>`,
/// `Arc<TankanjiIndex>`) so 60s idle unload drops only ~22 MiB of neural weights.
pub struct ConversionEngine {
    pub(crate) neural: NeuralEngine,
    assets: NeuralAssets,
    pub(crate) lexicons: Arc<NeuralLexicons>,
    pub tankanji: Arc<TankanjiIndex>,
    pub(crate) lexical: Arc<LexicalPredictor<VocabTrie>>,
    pub config: EngineConfig,
    gate: InferenceGate,
    automatic: bool,
}

/// Lifecycle state machine matching `docs/models/pure-rust-v2-engine.md`:
/// `Disabled | Dormant (Unloaded) | Loaded | Failed(cause)` (non-retry until config reload).
pub enum ResidentEngine {
    Disabled {
        assets: Option<NeuralAssets>,
        lexicons: Option<Arc<NeuralLexicons>>,
        tankanji: Arc<TankanjiIndex>,
        lexical: Arc<LexicalPredictor<VocabTrie>>,
        config: EngineConfig,
    },
    Dormant {
        assets: NeuralAssets,
        lexicons: Arc<NeuralLexicons>,
        tankanji: Arc<TankanjiIndex>,
        lexical: Arc<LexicalPredictor<VocabTrie>>,
        config: EngineConfig,
    },
    Loaded(Box<ConversionEngine>),
    Failed {
        assets: NeuralAssets,
        lexicons: Arc<NeuralLexicons>,
        tankanji: Arc<TankanjiIndex>,
        lexical: Arc<LexicalPredictor<VocabTrie>>,
        config: EngineConfig,
        cause: String,
    },
}

impl ResidentEngine {
    pub fn new_loaded(engine: ConversionEngine) -> Self {
        Self::Loaded(Box::new(engine))
    }

    pub fn new_dormant(
        assets: NeuralAssets,
        lexicons: Arc<NeuralLexicons>,
        tankanji: Arc<TankanjiIndex>,
        lexical: Arc<LexicalPredictor<VocabTrie>>,
        config: EngineConfig,
    ) -> Self {
        Self::Dormant {
            assets,
            lexicons,
            tankanji,
            lexical,
            config,
        }
    }

    pub fn new_disabled(
        assets: Option<NeuralAssets>,
        lexicons: Option<Arc<NeuralLexicons>>,
        tankanji: Arc<TankanjiIndex>,
        lexical: Arc<LexicalPredictor<VocabTrie>>,
        config: EngineConfig,
    ) -> Self {
        Self::Disabled {
            assets,
            lexicons,
            tankanji,
            lexical,
            config,
        }
    }

    pub fn state(&self) -> ResidentState {
        match self {
            Self::Disabled { .. } => ResidentState::Disabled,
            Self::Dormant { .. } => ResidentState::Dormant,
            Self::Loaded(_) => ResidentState::Loaded,
            Self::Failed { .. } => ResidentState::Failed,
        }
    }

    pub fn is_disabled(&self) -> bool {
        matches!(self, Self::Disabled { .. })
    }

    pub fn lexical(&self) -> &Arc<LexicalPredictor<VocabTrie>> {
        match self {
            Self::Disabled { lexical, .. }
            | Self::Dormant { lexical, .. }
            | Self::Failed { lexical, .. } => lexical,
            Self::Loaded(engine) => &engine.lexical,
        }
    }

    pub fn config_mut(&mut self) -> &mut EngineConfig {
        match self {
            Self::Disabled { config, .. }
            | Self::Dormant { config, .. }
            | Self::Failed { config, .. } => config,
            Self::Loaded(engine) => &mut engine.config,
        }
    }

    pub fn config(&self) -> &EngineConfig {
        match self {
            Self::Disabled { config, .. }
            | Self::Dormant { config, .. }
            | Self::Failed { config, .. } => config,
            Self::Loaded(engine) => &engine.config,
        }
    }

    /// Release ~22 MiB neural weights on 60s idle timeout while keeping all shared mmap lexicons.
    pub fn unload(&mut self) {
        if let Self::Loaded(engine) = self {
            *self = Self::Dormant {
                assets: engine.assets.clone(),
                lexicons: Arc::clone(&engine.lexicons),
                tankanji: Arc::clone(&engine.tankanji),
                lexical: Arc::clone(&engine.lexical),
                config: engine.config.clone(),
            };
        }
    }

    /// Live config toggle (`active_model == "none"` or `ai_rerank_enabled == false`) without restart.
    pub fn set_disabled(&mut self, disabled: bool) {
        if disabled {
            let (assets, lexicons, tankanji, lexical, config) = match self {
                Self::Disabled { .. } => return,
                Self::Dormant {
                    assets,
                    lexicons,
                    tankanji,
                    lexical,
                    config,
                }
                | Self::Failed {
                    assets,
                    lexicons,
                    tankanji,
                    lexical,
                    config,
                    ..
                } => (
                    Some(assets.clone()),
                    Some(Arc::clone(lexicons)),
                    Arc::clone(tankanji),
                    Arc::clone(lexical),
                    config.clone(),
                ),
                Self::Loaded(engine) => (
                    Some(engine.assets.clone()),
                    Some(Arc::clone(&engine.lexicons)),
                    Arc::clone(&engine.tankanji),
                    Arc::clone(&engine.lexical),
                    engine.config.clone(),
                ),
            };
            *self = Self::Disabled {
                assets,
                lexicons,
                tankanji,
                lexical,
                config,
            };
        } else {
            match self {
                Self::Disabled {
                    assets: Some(assets),
                    lexicons: Some(lexicons),
                    tankanji,
                    lexical,
                    config,
                } => {
                    *self = Self::Dormant {
                        assets: assets.clone(),
                        lexicons: Arc::clone(lexicons),
                        tankanji: Arc::clone(tankanji),
                        lexical: Arc::clone(lexical),
                        config: config.clone(),
                    };
                }
                Self::Failed {
                    assets,
                    lexicons,
                    tankanji,
                    lexical,
                    config,
                    ..
                } => {
                    *self = Self::Dormant {
                        assets: assets.clone(),
                        lexicons: Arc::clone(lexicons),
                        tankanji: Arc::clone(tankanji),
                        lexical: Arc::clone(lexical),
                        config: config.clone(),
                    };
                }
                _ => {}
            }
        }
    }

    /// Reload neural assets on config change (`ConfigReload(enabled=true, assetChanged=true)`).
    pub fn reload_assets(&mut self, new_assets: NeuralAssets) {
        let (lexicons, tankanji, lexical, config) = match self {
            Self::Disabled {
                lexicons: Some(lexicons),
                tankanji,
                lexical,
                config,
                ..
            } => (
                Arc::clone(lexicons),
                Arc::clone(tankanji),
                Arc::clone(lexical),
                config.clone(),
            ),
            Self::Disabled { lexicons: None, .. } => return,
            Self::Dormant {
                lexicons,
                tankanji,
                lexical,
                config,
                ..
            }
            | Self::Failed {
                lexicons,
                tankanji,
                lexical,
                config,
                ..
            } => (
                Arc::clone(lexicons),
                Arc::clone(tankanji),
                Arc::clone(lexical),
                config.clone(),
            ),
            Self::Loaded(engine) => (
                Arc::clone(&engine.lexicons),
                Arc::clone(&engine.tankanji),
                Arc::clone(&engine.lexical),
                engine.config.clone(),
            ),
        };
        *self = Self::Dormant {
            assets: new_assets,
            lexicons,
            tankanji,
            lexical,
            config,
        };
    }

    /// Live update of `cpu_threads` (`0` = auto, `1`, `2`, `4`) without reloading weights.
    pub fn set_cpu_threads(&mut self, cpu_threads: usize) {
        self.config_mut().cpu_threads = cpu_threads;
        if let Self::Loaded(engine) = self {
            engine.neural.set_cpu_threads(cpu_threads);
        }
    }

    /// Returns the active resolved thread count when loaded, or `None` when unloaded/disabled.
    pub fn active_cpu_threads(&self) -> Option<usize> {
        match self {
            Self::Loaded(engine) => Some(engine.neural.cpu_threads()),
            _ => None,
        }
    }

    /// Load weights on demand (`Dormant -> Loaded`). Fails closed into `Failed(cause)` and never
    /// retries on every keystroke until `reload_assets` or `set_disabled(false)`.
    pub fn get(&mut self) -> Result<&mut ConversionEngine, String> {
        let threads = self.config().cpu_threads;
        self.get_with(|assets| NeuralEngine::open_with_threads(assets, threads))
    }

    fn get_with(
        &mut self,
        loader: impl FnOnce(&NeuralAssets) -> Result<NeuralEngine, String>,
    ) -> Result<&mut ConversionEngine, String> {
        match self {
            Self::Disabled { .. } => return Err("neural engine disabled".into()),
            Self::Failed { cause, .. } => return Err(cause.clone()),
            Self::Loaded(_) => {}
            Self::Dormant {
                assets,
                lexicons,
                tankanji,
                lexical,
                config,
            } => match loader(assets) {
                Ok(neural) => {
                    *self = Self::Loaded(Box::new(ConversionEngine {
                        neural,
                        assets: assets.clone(),
                        lexicons: Arc::clone(lexicons),
                        tankanji: Arc::clone(tankanji),
                        lexical: Arc::clone(lexical),
                        config: config.clone(),
                        gate: InferenceGate::none(),
                        automatic: false,
                    }));
                }
                Err(cause) => {
                    *self = Self::Failed {
                        assets: assets.clone(),
                        lexicons: Arc::clone(lexicons),
                        tankanji: Arc::clone(tankanji),
                        lexical: Arc::clone(lexical),
                        config: config.clone(),
                        cause: cause.clone(),
                    };
                    return Err(cause);
                }
            },
        }
        let Self::Loaded(engine) = self else {
            unreachable!()
        };
        Ok(engine)
    }
}

/// Shared with the input thread. Always resident even while neural weights are unloaded/disabled.
pub struct LexicalPredictor<L: LexiconProvider> {
    pub kanji: KanjiReadingsTable,
    pub lexicon: L,
    pub english: Option<EnglishAssist>,
    personal: Mutex<Arc<PersonalIndex>>,
}

struct PersonalUpdate<'a>(MutexGuard<'a, Arc<PersonalIndex>>);

impl Deref for PersonalUpdate<'_> {
    type Target = PersonalIndex;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for PersonalUpdate<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        Arc::make_mut(&mut self.0)
    }
}

impl<L: LexiconProvider> LexicalPredictor<L> {
    pub fn new(
        kanji: KanjiReadingsTable,
        lexicon: L,
        english: Option<EnglishAssist>,
    ) -> Self {
        Self {
            kanji,
            lexicon,
            english,
            personal: Mutex::new(Arc::new(PersonalIndex::default())),
        }
    }

    pub fn with_personal(mut self, personal: PersonalIndex) -> Self {
        self.personal = Mutex::new(Arc::new(personal));
        self
    }

    /// Fast `<0.2ms` contextual English word completion using loaded `EnglishAssist`.
    pub fn predict_english_word(
        &self,
        left_context: &str,
        prefix: &str,
        limit: usize,
    ) -> Vec<String> {
        self.english
            .as_ref()
            .map(|e| e.predict_words(left_context, prefix, limit))
            .unwrap_or_default()
    }

    /// Snapshot the index without holding its lock during lookup, alignment or inference.
    pub fn personal(&self) -> Arc<PersonalIndex> {
        self.personal
            .lock()
            .expect("personal update panicked; restart the engine before reading history")
            .clone()
    }

    /// Private requests must not read the index, even for alignment or lattice edges.
    pub(crate) fn personal_for(&self, private: bool) -> Option<Arc<PersonalIndex>> {
        (!private).then(|| self.personal())
    }

    /// Pure lexical conversion (personal exact matches + deterministic rewriters + SudachiDict
    /// Viterbi N-best lattice) routed through `CandidatePool` so `active_model = "none"`, neural
    /// fallback, and `kaeru-engine-ffi` obey the exact same 11-layer hierarchy & literal guarantees.
    pub fn convert_lexical(
        &self,
        request: &ConvertRequest,
        rewriters: &crate::rewriters::RewriterConfig,
    ) -> ConvertResult {
        let t0 = Instant::now();
        let norm = normalize_hiragana(&request.reading);
        let personal = self.personal_for(request.private);
        let cap = request.max_candidates.max(1);
        let mut pool = CandidatePool::new();
        if let Some(p) = personal.as_deref() {
            for hit in p.exact_matches(&norm) {
                pool.push(
                    CandidateLayer::PersonalExact,
                    CandidateItem {
                        text: hit.surface,
                        source: hit.source.into(),
                        score: hit.boost,
                        edit_kind: EditKind::Exact,
                        reading_verified: true,
                    },
                );
            }
        }
        for (layer, rw) in crate::rewriters::run_rewriters(&norm, rewriters) {
            pool.push(layer, rw);
        }
        let builder = LatticeBuilder::new(&self.lexicon, personal.as_deref());
        for (i, path) in builder
            .generate_nbest(&norm, cap.clamp(8, 32), false)
            .into_iter()
            .enumerate()
        {
            let layer = if i == 0 {
                CandidateLayer::PrimaryExact
            } else {
                CandidateLayer::LexiconCommonKanji
            };
            pool.push(
                layer,
                CandidateItem {
                    text: path.surface,
                    source: "lexicon_lattice".into(),
                    score: -(i as f32) * 0.25,
                    edit_kind: EditKind::Exact,
                    reading_verified: true,
                },
            );
        }
        for lit in [norm.clone(), to_katakana(&norm)] {
            if !lit.is_empty() {
                pool.push(
                    CandidateLayer::GuaranteedLiterals,
                    CandidateItem {
                        text: lit,
                        source: "literal".into(),
                        score: -20.0,
                        edit_kind: EditKind::Exact,
                        reading_verified: true,
                    },
                );
            }
        }
        let (candidates, layer_counts) = pool.finalize(cap);
        ConvertResult {
            candidates,
            confidence: 0.0,
            elapsed_us: t0.elapsed().as_micros() as u64,
            mode: DecoderMode::NeuralBeam,
            trace: ConversionTrace {
                route: "LexicalOnly",
                stages: Vec::new(),
                layer_counts,
            },
        }
    }

    /// Copy only if a lookup is still using the previous snapshot.
    pub fn personal_mut(&self) -> impl DerefMut<Target = PersonalIndex> + '_ {
        PersonalUpdate(
            self.personal
                .lock()
                .expect("personal update panicked; restart the engine before reading history"),
        )
    }

    /// Extracts recent Japanese content words from `left_context` whose reading starts with `prefix_hira`.
    fn match_context_words_for_prefix(&self, left_context: &str, prefix_hira: &str) -> Vec<String> {
        if left_context.is_empty() || prefix_hira.is_empty() {
            return Vec::new();
        }
        let pchars: Vec<char> = prefix_hira.chars().collect();
        let is_kata = |c: char| ('\u{30A1}'..='\u{30F6}').contains(&c) || c == 'ー';
        let is_kanji = crate::reading_cursor::is_kanji;
        let kata_to_hira = |c: char| -> char {
            let o = c as u32;
            if (0x30A1..=0x30F6).contains(&o) {
                char::from_u32(o - 0x60).unwrap_or(c)
            } else {
                c
            }
        };

        let chars: Vec<char> = left_context.chars().collect();
        let mut raw_words: Vec<String> = Vec::new();
        let mut i = 0usize;
        while i < chars.len() {
            if is_kanji(chars[i]) {
                let start = i;
                while i < chars.len() && (is_kanji(chars[i]) || chars[i] == '々') {
                    i += 1;
                }
                let run: String = chars[start..i].iter().collect();
                if run.chars().count() >= 2 {
                    raw_words.push(run);
                }
            } else if is_kata(chars[i]) {
                let start = i;
                while i < chars.len() && is_kata(chars[i]) {
                    i += 1;
                }
                let kata_run: String = chars[start..i].iter().collect();
                if kata_run.chars().count() >= 2 {
                    raw_words.push(kata_run.clone());
                }
                if i < chars.len() && is_kanji(chars[i]) {
                    let k_start = i;
                    while i < chars.len() && (is_kanji(chars[i]) || chars[i] == '々') {
                        i += 1;
                    }
                    let k_run: String = chars[k_start..i].iter().collect();
                    if k_run.chars().count() >= 2 {
                        raw_words.push(k_run.clone());
                    }
                    raw_words.push(format!("{kata_run}{k_run}"));
                }
            } else {
                i += 1;
            }
        }

        let reading_starts_with_prefix = |r: &str| -> bool {
            let rc: Vec<char> = r.chars().collect();
            let k = rc.len().min(pchars.len());
            k > 0 && rc[..k] == pchars[..k]
        };

        let mut matches: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        for word in raw_words.into_iter().rev() {
            let wchars: Vec<char> = word.chars().collect();
            if wchars.is_empty() {
                continue;
            }
            let first = wchars[0];
            let matched = if is_kata(first) {
                let w_hira: String = wchars.iter().map(|&c| kata_to_hira(c)).collect();
                w_hira.starts_with(prefix_hira)
            } else if is_kanji(first) {
                let mut ok = self
                    .kanji
                    .multi_readings(&word)
                    .into_iter()
                    .any(|r| r.starts_with(prefix_hira));
                if !ok && wchars.len() >= 2 {
                    let head2: String = wchars[..2].iter().collect();
                    ok = self
                        .kanji
                        .multi_readings(&head2)
                        .into_iter()
                        .any(|r| r.starts_with(prefix_hira));
                }
                if !ok {
                    for r1 in self.kanji.single_readings(first) {
                        if r1.starts_with(prefix_hira) {
                            ok = true;
                            break;
                        }
                        if let Some(rem) = prefix_hira.strip_prefix(r1) {
                            if rem.is_empty() {
                                ok = true;
                                break;
                            }
                            if let Some(&second) = wchars.get(1) {
                                if is_kanji(second)
                                    && self
                                        .kanji
                                        .single_readings(second)
                                        .into_iter()
                                        .any(|r2| r2.starts_with(rem) || rem.starts_with(r2))
                                {
                                    ok = true;
                                    break;
                                }
                            }
                        } else if reading_starts_with_prefix(r1) && pchars.len() == 1 {
                            ok = true;
                            break;
                        }
                    }
                }
                ok
            } else {
                false
            };
            if matched && seen.insert(word.clone()) {
                matches.push(word);
                if matches.len() >= 6 {
                    break;
                }
            }
        }
        matches
    }

    /// Returns true when `(reading, top)` is an unattested incomplete mid-word prefix (>= 3 chars,
    /// no common exact lexicon match, and backed by a common strictly-longer prefix word whose
    /// surface either matches a pure-kana rendering or shares >= 2 leading chars with `top`).
    pub fn is_incomplete_prefix(&self, reading: &str, top: Option<&str>) -> bool {
        let Some(top) = top.filter(|s| !s.is_empty()) else {
            return false;
        };
        let norm = normalize_hiragana(reading);
        if norm.chars().count() < 3 {
            return false;
        }
        if self
            .lexicon
            .exact_lookup(&norm, 6)
            .iter()
            .any(|e| e.cost < 9500)
        {
            return false;
        }
        let is_phonetic = top == norm || top == to_katakana(&norm);
        self.lexicon
            .prefix_lookup(&norm, 6)
            .iter()
            .any(|e| {
                e.reading.len() > norm.len()
                    && e.cost < 6500
                    && (is_phonetic
                        || top
                            .chars()
                            .zip(e.surface.chars())
                            .take_while(|(a, b)| a == b)
                            .count()
                            >= 2)
            })
    }

    /// Collect and rank by prior, including local context and history, without model scoring.
    pub fn predict(&self, req: &PredictRequest) -> PredictResult {
        let start = Instant::now();
        let (words, _) = self.collect(req);
        PredictResult {
            candidates: words,
            elapsed_us: start.elapsed().as_micros() as u64,
        }
    }

    fn completion_split<'a>(&self, reading: &'a str) -> Option<(String, &'a str)> {
        if self.lexicon.exact_lookup(reading, 1).first().is_some_and(|entry| {
            matches!(entry.pos_cat, 1 | 2)
                && entry.surface.chars().any(crate::reading_cursor::is_kanji)
        }) {
            return None;
        }
        let mut cuts = reading.char_indices();
        cuts.nth(1)?;
        for (i, _) in cuts.clone().rev() {
            let head = &reading[..i];
            if self
                .lexicon
                .exact_lookup(head, 8)
                .iter()
                .any(|entry| entry.pos_cat == 5 && entry.surface == head)
            {
                return Some((head.to_owned(), &reading[i..]));
            }
        }
        for (i, _) in cuts.rev() {
            let head = &reading[..i];
            if let Some(stem) = head.strip_suffix(is_noun_particle) {
                if let Some(entry) = self
                    .lexicon
                    .exact_lookup(stem, 1)
                    .into_iter()
                    .find(|entry| {
                        entry.cost <= 9000 && !is_noisy_lexicon_surface(&entry.surface, stem)
                    })
                {
                    return Some((entry.surface + &head[stem.len()..], &reading[i..]));
                }
            }
        }
        None
    }

    /// Return the bounded pool and the length of its fixed exact-registration prefix.
    pub(crate) fn collect(&self, req: &PredictRequest) -> (Vec<CandidateItem>, usize) {
        fn add(pool: &mut Vec<CandidateItem>, text: String, source: &str, score: f32) {
            if let Some(hit) = pool.iter_mut().find(|item| item.text == text) {
                if hit.source == "lexicon_compound" && source == "lexicon_prefix" {
                    hit.score = hit.score.max(score);
                }
            } else {
                pool.push(CandidateItem {
                    text,
                    source: source.into(),
                    score,
                    edit_kind: EditKind::Exact,
                    reading_verified: true,
                });
            }
        }

        let personal = self.personal_for(req.private);
        let prefix_hira = normalize_hiragana(&req.prefix_reading);
        let limit = req.limit.clamp(1, 16);
        let mut pool = Vec::new();
        let mut protected = 0;

        if let Some(index) = personal.as_ref().filter(|_| !prefix_hira.is_empty()) {
            let mut hits = index.prefix_predictions(&prefix_hira, limit);
            for hit in hits.extract_if(.., |hit| {
                hit.source == "user_dictionary" && hit.reading == prefix_hira
            }) {
                add(&mut pool, hit.surface, hit.source, hit.boost);
            }
            protected = pool.len();
            if !req.left_context.is_empty() {
                for hit in index.context_predictions(&req.left_context, &prefix_hira, limit) {
                    add(&mut pool, hit.surface, hit.source, hit.boost);
                }
            }
            let continuing = crate::personal::can_trigger_zero_query(&req.left_context);
            for hit in hits {
                if continuing && hit.source == "personal_history" && hit.reading != prefix_hira {
                    let verb = format!("{}する", hit.reading);
                    if self.lexicon.exact_lookup(&verb, 8).iter().any(|entry| {
                        entry.surface.strip_suffix("する") == Some(hit.surface.as_str())
                    }) {
                        add(
                            &mut pool,
                            format!("{}します", hit.surface),
                            "personal_compound",
                            hit.boost,
                        );
                    }
                }
                add(&mut pool, hit.surface, hit.source, hit.boost);
            }
        }

        if !req.private && !req.left_context.is_empty() && !prefix_hira.is_empty() {
            for (i, w) in self
                .match_context_words_for_prefix(&req.left_context, &prefix_hira)
                .into_iter()
                .enumerate()
            {
                add(&mut pool, w, "context_vocab", 1.45 - (i as f32) * 0.1);
            }
        }

        let is_mixed_kata_hira_artifact = |s: &str| {
            let mut has_kata = false;
            let mut has_hira = false;
            for c in s.chars() {
                if ('\u{30A1}'..='\u{30F6}').contains(&c) {
                    has_kata = true;
                } else if ('\u{3041}'..='\u{3096}').contains(&c) {
                    has_hira = true;
                }
            }
            has_kata && has_hira && !s.chars().any(crate::reading_cursor::is_kanji)
        };

        if prefix_hira.chars().count() >= 3 && prefix_hira.chars().count() <= 16 {
            if let Some((head_surf, tail_hira)) = self.completion_split(&prefix_hira) {
                if !req.private && !req.left_context.is_empty() {
                    for (i, w) in self
                        .match_context_words_for_prefix(&req.left_context, tail_hira)
                        .into_iter()
                        .take(3)
                        .enumerate()
                    {
                        add(
                            &mut pool,
                            format!("{head_surf}{w}"),
                            "context_compound",
                            1.65 - (i as f32) * 0.1,
                        );
                    }
                }
                if let Some(personal) = &personal {
                    let registered = pool.iter().any(|item| item.source == "user_dictionary");
                    for hit in personal.prefix_predictions(tail_hira, 4) {
                        if registered && hit.source == "user_dictionary" {
                            continue;
                        }
                        add(
                            &mut pool,
                            format!("{head_surf}{}", hit.surface),
                            "personal_compound",
                            (hit.boost * 0.7).clamp(0.8, 1.55),
                        );
                    }
                }
                if tail_hira.chars().count() >= 2 || pool.len() < 3 {
                    for entry in self.lexicon.prefix_lookup(tail_hira, 4) {
                        if entry.cost > 9000
                            || is_noisy_lexicon_surface(&entry.surface, &entry.reading)
                        {
                            continue;
                        }
                        let combined = format!("{head_surf}{}", entry.surface);
                        if is_mixed_kata_hira_artifact(&combined) {
                            continue;
                        }
                        add(
                            &mut pool,
                            combined,
                            "lexicon_compound",
                            0.35 - (entry.cost as f32) * 0.00025,
                        );
                    }
                }
            }
        }

        let is_pure_katakana = |s: &str| {
            !s.is_empty()
                && s.chars()
                    .all(|c| ('\u{30A1}'..='\u{30F6}').contains(&c) || c == 'ー')
        };
        let ends_with_clause_particle = prefix_hira.chars().count() >= 3
            && prefix_hira
                .chars()
                .last()
                .is_some_and(|c| is_noun_particle(c) && c != 'の');

        if ends_with_clause_particle && prefix_hira.chars().count() <= 10 {
            let mut chars = prefix_hira.chars();
            if let Some(part) = chars.next_back() {
                let stem: String = chars.collect();
                for (i, entry) in self.lexicon.exact_lookup(&stem, 2).into_iter().enumerate() {
                    if entry.cost <= 10000 && !is_noisy_lexicon_surface(&entry.surface, &stem) {
                        add(
                            &mut pool,
                            format!("{}{part}", entry.surface),
                            "lexicon_bunsetsu",
                            0.45 - (i as f32) * 0.35,
                        );
                    }
                }
            }
        }

        if !prefix_hira.is_empty() {
            let raw_entries = self.lexicon.prefix_lookup(&prefix_hira, limit * 4);
            for entry in raw_entries {
                if is_noisy_lexicon_surface(&entry.surface, &entry.reading) {
                    continue;
                }
                let katakana = is_pure_katakana(&entry.surface);
                let extra = entry
                    .reading
                    .chars()
                    .count()
                    .saturating_sub(prefix_hira.chars().count());
                let loanword = katakana
                    && entry.pos_cat == 1
                    && entry
                        .reading
                        .contains(['ー', 'ぱ', 'ぴ', 'ぷ', 'ぺ', 'ぽ', 'ゔ']);
                let continues = loanword
                    || entry.surface.starts_with(&prefix_hira)
                    || entry.pos_cat == crate::lexicon::EXPRESSION;
                let mut prior = if continues && extra > 0 {
                    1.15 / (1. + extra as f32 * 0.025 + entry.cost.max(0) as f32 * 0.0001)
                } else {
                    -(entry.cost as f32) * 0.00025
                };
                if katakana && !loanword && entry.surface.chars().count() <= 4 {
                    prior -= 1.35;
                }
                if ends_with_clause_particle && extra > 0 && !continues {
                    prior -= 0.9;
                }
                add(&mut pool, entry.surface, "lexicon_prefix", prior);
            }
        }

        pool[protected..].sort_by(|a, b| b.score.total_cmp(&a.score));
        pool.truncate(limit.min(8));
        let protected = protected.min(pool.len());
        (pool, protected)
    }
}

impl ConversionEngine {
    pub fn new(
        neural: NeuralEngine,
        assets: NeuralAssets,
        lexicons: Arc<NeuralLexicons>,
        kanji: KanjiReadingsTable,
        vocab: VocabTrie,
        personal: PersonalIndex,
        config: EngineConfig,
    ) -> Self {
        let tankanji = Arc::new(TankanjiIndex::from_kanji_table(&kanji));
        let lexical = Arc::new(LexicalPredictor::new(kanji, vocab, None).with_personal(personal));
        Self {
            neural,
            assets,
            lexicons,
            tankanji,
            lexical,
            config,
            gate: InferenceGate::none(),
            automatic: false,
        }
    }

    pub fn from_shared(
        neural: NeuralEngine,
        assets: NeuralAssets,
        lexicons: Arc<NeuralLexicons>,
        tankanji: Arc<TankanjiIndex>,
        lexical: Arc<LexicalPredictor<VocabTrie>>,
        config: EngineConfig,
    ) -> Self {
        Self {
            neural,
            assets,
            lexicons,
            tankanji,
            lexical,
            config,
            gate: InferenceGate::none(),
            automatic: false,
        }
    }

    pub fn with_english(mut self, english: EnglishAssist) -> Self {
        Arc::get_mut(&mut self.lexical)
            .expect("with_english called before engine was shared")
            .english = Some(english);
        self
    }

    pub fn lexical_predictor(&self) -> Arc<LexicalPredictor<VocabTrie>> {
        Arc::clone(&self.lexical)
    }

    pub fn neural_lexicons(&self) -> Arc<NeuralLexicons> {
        Arc::clone(&self.lexicons)
    }

    pub fn assets(&self) -> &NeuralAssets {
        &self.assets
    }

    pub fn neural(&self) -> &NeuralEngine {
        &self.neural
    }

    pub fn clear_context(&mut self) {
        // Pure Rust v2 CharLM is stateless per request (zero cross-request KV carryover).
    }

    /// Run a background/automatic job with cooperative cancellation and an absolute deadline.
    pub fn with_inference_limits<T>(
        &mut self,
        deadline: Instant,
        cancel: Arc<AtomicBool>,
        f: impl FnOnce(&mut Self) -> T,
    ) -> T {
        let prev_gate = std::mem::replace(
            &mut self.gate,
            InferenceGate::from_parts(Some(cancel), Some(deadline)),
        );
        let prev_auto = std::mem::replace(&mut self.automatic, true);
        struct Reset<'a> {
            engine: &'a mut ConversionEngine,
            gate: InferenceGate,
            automatic: bool,
        }
        impl Drop for Reset<'_> {
            fn drop(&mut self) {
                self.engine.gate = std::mem::take(&mut self.gate);
                self.engine.automatic = self.automatic;
            }
        }
        let guard = Reset {
            engine: self,
            gate: prev_gate,
            automatic: prev_auto,
        };
        f(guard.engine)
    }

    pub(crate) fn is_automatic(&self) -> bool {
        self.automatic
    }

    pub(crate) fn is_aborted(&self) -> bool {
        self.gate.is_cancelled() || self.gate.deadline_exceeded()
    }

    pub(crate) fn check_gate(&self) -> Result<(), String> {
        match self.gate.check() {
            Ok(()) => Ok(()),
            Err(NeuralError::Cancelled) => Err("cancelled".into()),
            Err(NeuralError::DeadlineExceeded) => {
                crate::release_metrics::record_deadline(Some(Instant::now()));
                Err("deadline exceeded".into())
            }
            Err(other) => Err(other.to_string()),
        }
    }

    fn scoped_gate(&self, budget_ms: u32) -> InferenceGate {
        let local_dl = Instant::now() + Duration::from_millis(budget_ms.max(10) as u64);
        if self.automatic {
            // Preserve the outer worker cancel flag & tighten the deadline to local_dl.
            self.gate.with_tighter_deadline(local_dl)
        } else {
            InferenceGate::with_deadline(local_dl)
        }
    }

    /// Extracts a clean single-line left context tail (`before ||| after` -> `before`).
    pub(crate) fn sanitize_left_context(left_context: &str, max_chars: usize) -> String {
        let raw_left = left_context.split(" ||| ").next().unwrap_or("");
        let last_line = raw_left.rsplit(['\n', '\r']).next().unwrap_or("");
        let cleaned: String = last_line
            .chars()
            .filter_map(|c| {
                if c == '\t' {
                    Some(' ')
                } else if c == '\u{FFFC}' || c.is_control() {
                    None
                } else {
                    Some(c)
                }
            })
            .collect();
        let trimmed = cleaned.trim();
        if trimmed.is_empty()
            || matches!(
                trimmed,
                "-" | "*" | "•" | "・" | "→" | "->" | "=>" | "ー＞" | "＞" | ">" | ":" | "："
            )
            || trimmed.ends_with("->")
            || trimmed.ends_with("=>")
            || trimmed.ends_with('→')
            || trimmed.ends_with("ー＞")
        {
            return String::new();
        }
        let body = cleaned
            .strip_prefix("- ")
            .or_else(|| cleaned.strip_prefix("* "))
            .unwrap_or(&cleaned);
        body.chars()
            .rev()
            .take(max_chars)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect()
    }

    /// Extracts a clean single-line right context head after the cursor (`before ||| after` -> `after`).
    pub fn sanitize_right_context(context: &str, max_chars: usize) -> String {
        let Some((_, raw_right)) = context.split_once(" ||| ") else {
            return String::new();
        };
        let first_line = raw_right.split(['\n', '\r']).next().unwrap_or("");
        let cleaned: String = first_line
            .chars()
            .filter_map(|c| {
                if c == '\t' {
                    Some(' ')
                } else if c == '\u{FFFC}' || c.is_control() {
                    None
                } else {
                    Some(c)
                }
            })
            .collect();
        if cleaned.trim().is_empty() {
            return String::new();
        }
        cleaned.chars().take(max_chars).collect()
    }

    pub(crate) fn build_ascii_case_candidates(raw: &str, prefer_upper: bool) -> Vec<String> {
        let mut out = Vec::with_capacity(3);
        let mut push_uniq = |s: String| {
            if !s.is_empty() && !out.contains(&s) {
                out.push(s);
            }
        };
        let lower = raw.to_ascii_lowercase();
        let upper = raw.to_ascii_uppercase();
        let mut title = String::with_capacity(lower.len());
        let mut chs = lower.chars();
        if let Some(first) = chs.next() {
            title.push(first.to_ascii_uppercase());
            title.push_str(chs.as_str());
        }
        let user_cased = raw.bytes().any(|b| b.is_ascii_uppercase());
        if user_cased {
            push_uniq(raw.to_string());
            push_uniq(lower);
            if raw.len() <= 6 {
                push_uniq(upper);
            }
        } else if prefer_upper {
            push_uniq(upper);
            push_uniq(lower);
            if raw.len() >= 3 {
                push_uniq(title);
            }
        } else {
            push_uniq(lower);
            push_uniq(title);
            if raw.len() <= 6 {
                push_uniq(upper);
            }
        }
        out
    }

    pub fn convert(&mut self, req: &ConvertRequest) -> Result<ConvertResult, String> {
        ConversionPipelineFsm::run(self, req)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_neural_convert(
        &self,
        reading: &str,
        left_context: &str,
        right_context: &str,
        corrections: &[(String, String)],
        mode: DecodeMode,
        top_k: usize,
        gate: &InferenceGate,
    ) -> Result<Vec<CandidateItem>, String> {
        let t0 = Instant::now();
        match self.neural.convert(
            reading,
            left_context,
            right_context,
            corrections,
            &self.lexical.lexicon,
            &self.tankanji,
            &self.lexicons,
            mode,
            top_k,
            gate,
        ) {
            Ok(res) => {
                let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
                if res.decode_calls > 0 {
                    crate::release_metrics::record_neural_decode(
                        res.decode_calls,
                        elapsed_ms,
                        self.neural.cpu_threads(),
                    );
                }
                let src = if res.used_beam {
                    "neural_beam"
                } else {
                    "neural_fast"
                };
                Ok(res
                    .candidates
                    .into_iter()
                    .filter(|c| !c.text.is_empty())
                    .map(|c| CandidateItem {
                        text: c.text,
                        source: src.into(),
                        score: c.score as f32,
                        edit_kind: EditKind::Exact,
                        reading_verified: true,
                    })
                    .collect())
            }
            Err(NeuralError::Cancelled) => Err("cancelled".into()),
            Err(NeuralError::DeadlineExceeded) => {
                crate::release_metrics::record_deadline(Some(Instant::now()));
                Err("deadline exceeded".into())
            }
            Err(NeuralError::InvalidInput(msg)) => Err(msg),
            Err(NeuralError::Model(msg)) => {
                crate::release_metrics::record_failure();
                Err(msg)
            }
        }
    }

    pub(crate) fn decode_pure_japanese_segment(
        &mut self,
        running_ctx: &str,
        kana: &str,
        req: &ConvertRequest,
    ) -> Result<Vec<String>, String> {
        self.check_gate()?;
        // Callers already omit external `req.left_context` when `req.private` is true, so
        // `running_ctx` contains only already-composed segments of the current utterance
        // (e.g. `"python"` before `"でかく"` -> `"で書く"`).
        let left = Self::sanitize_left_context(running_ctx, 32);
        let right = Self::sanitize_right_context(running_ctx, 24);
        let gate = self.scoped_gate(req.budget_ms);
        let corrections = if req.private {
            Vec::new()
        } else {
            self.lexical.personal().explicit_corrections(16)
        };
        let items = self.run_neural_convert(
            kana,
            &left,
            &right,
            &corrections,
            DecodeMode::Beam,
            req.max_candidates.clamp(4, 12),
            &gate,
        )?;
        Ok(items.into_iter().map(|c| c.text).collect())
    }

    pub(crate) fn decode_exact_beams(
        &mut self,
        norm: &str,
        req: &ConvertRequest,
        pool: Option<&mut CandidatePool>,
    ) -> Result<(Vec<CandidateItem>, bool), String> {
        self.check_gate()?;
        let (left, right) = if req.private {
            (String::new(), String::new())
        } else {
            (
                Self::sanitize_left_context(&req.left_context, 32),
                Self::sanitize_right_context(&req.left_context, 24),
            )
        };
        let gate = self.scoped_gate(req.budget_ms);
        let corrections = if req.private {
            Vec::new()
        } else {
            self.lexical.personal().explicit_corrections(16)
        };

        let norm_chars = norm.chars().count();
        // Explorer natively scores up to 128 kana in one pass without chopping mid-word;
        // only chunk readings that exceed Explorer's safe single-pass window (> 100 chars).
        let chunks = if norm_chars > 100 {
            crate::segmenter::split_reading_chunks(norm, 80)
        } else {
            vec![norm.to_string()]
        };
        let decode_mode = if self.config.mode == DecoderMode::NeuralFast && self.automatic {
            DecodeMode::Fast
        } else {
            DecodeMode::Beam
        };

        if chunks.len() > 1 {
            let mut running_left = left;
            let mut chunk_results: Vec<Vec<CandidateItem>> = Vec::with_capacity(chunks.len());
            for (ci, chunk) in chunks.iter().enumerate() {
                self.check_gate()?;
                let chunk_right = if ci + 1 == chunks.len() {
                    right.as_str()
                } else {
                    ""
                };
                let cands = self
                    .run_neural_convert(
                        chunk,
                        &running_left,
                        chunk_right,
                        &corrections,
                        decode_mode,
                        4,
                        &gate,
                    )
                    .unwrap_or_else(|_| {
                        self.lattice_candidates(chunk, req, false, 4, -5.0)
                    });
                let best = cands
                    .first()
                    .map(|c| c.text.as_str())
                    .unwrap_or(chunk.as_str());
                running_left.push_str(best);
                chunk_results.push(cands);
            }
            crate::release_metrics::record_chunks(&chunk_results);
            let combined: String = chunk_results
                .iter()
                .zip(&chunks)
                .map(|(c, raw)| c.first().map(|x| x.text.as_str()).unwrap_or(raw.as_str()))
                .collect();
            let total_score: f32 = chunk_results
                .iter()
                .filter_map(|c| c.first().map(|x| x.score))
                .sum();
            let mut out = vec![CandidateItem {
                text: combined,
                source: "neural_chunked".into(),
                score: total_score,
                edit_kind: EditKind::Exact,
                reading_verified: true,
            }];
            // Offer up to 2 runner-up alternatives from the last chunk.
            if let Some(last_cands) = chunk_results.last() {
                let prefix: String = chunk_results[..chunk_results.len() - 1]
                    .iter()
                    .zip(&chunks)
                    .map(|(c, raw)| c.first().map(|x| x.text.as_str()).unwrap_or(raw.as_str()))
                    .collect();
                for alt in last_cands.iter().skip(1).take(2) {
                    out.push(CandidateItem {
                        text: format!("{prefix}{}", alt.text),
                        source: "neural_chunked".into(),
                        score: total_score - 0.5,
                        edit_kind: EditKind::Exact,
                        reading_verified: true,
                    });
                }
            }
            return Ok((out, true));
        }

        let top_k = if norm_chars <= 3 {
            req.max_candidates.clamp(6, 7)
        } else {
            req.max_candidates.clamp(6, 16)
        };
        let mut items = self.run_neural_convert(
            norm,
            &left,
            &right,
            &corrections,
            decode_mode,
            top_k,
            &gate,
        )?;
        // Guard against typo-alias lexicon entries (e.g. `ふいんき -> 雰囲気` in `words.klex` /
        // `reserve.klex`) masquerading as `EditKind::Exact` Rank #1 before `EvaluateTypo`:
        // if a beam candidate is not an exact `vocab_trie` hit, fails `ReadingAligner` for `norm`,
        // AND matches a `typo::expand_typo_variants` reading cleanly, drop it from `exact_beams`
        // so `EvaluateTypo` routes it properly into `VerifiedTypoRepair` (or promotes it only when
        // verified keystrokes confirm the repair).
        if norm_chars >= 3 && !items.is_empty() {
            let personal = self.lexical.personal_for(req.private);
            let aligner = crate::reading_cursor::ReadingAligner::new(
                &self.lexical.kanji,
                personal.as_deref(),
            );
            let mut typo_vars_cache: Option<Vec<(String, EditKind, f32)>> = None;
            items.retain(|item| {
                if aligner.verify_surface(norm, &item.text, 0).complete {
                    return true;
                }
                if self
                    .lexical
                    .lexicon
                    .exact_lookup(norm, 16)
                    .iter()
                    .any(|e| e.surface == item.text)
                {
                    return true;
                }
                let vars = typo_vars_cache.get_or_insert_with(|| {
                    crate::typo::expand_typo_variants(norm, &self.lexical.lexicon)
                });
                !vars
                    .iter()
                    .any(|(v, _, _)| aligner.verify_surface(v, &item.text, 0).complete)
            });
        }
        if let Some(p) = pool {
            if items.len() >= 2 && norm_chars > 0 {
                let gap = ((items[0].score - items[1].score) / norm_chars as f32).clamp(0.0, 1.0);
                if gap.is_finite() {
                    p.set_confidence(gap);
                }
            } else if items.len() == 1 {
                p.set_confidence(0.5);
            }
        }
        Ok((items, false))
    }

    /// Evaluates verified-keystroke typo repair hypotheses (`PipelineStage::VerifyCorrection`).
    /// Returns `true` when the exact conversion is already clean or a repair was promoted to Rank #1
    /// (so `ExpandReadings` can be skipped); returns `false` when lexical fallback search is warranted.
    pub(crate) fn verify_correction(
        &mut self,
        norm: &str,
        req: &ConvertRequest,
        variants: &[(String, EditKind, f32)],
        pool: &mut CandidatePool,
    ) -> bool {
        if variants.is_empty() || self.is_aborted() {
            return true;
        }
        let promoted = self.evaluate_typo_variants(norm, req, variants, pool, true);
        if promoted {
            return true;
        }
        // If no variant led, check whether the primary candidate is already natural (clean sentence)
        // vs garbled/unknown katakana fallback (`キプを亡くした` -> needs `ExpandReadings`).
        let Some(primary) = pool.primary_exact() else {
            return false;
        };
        !has_unknown_katakana_run(&self.lexical.lexicon, &primary.text)
    }

    /// Evaluates 1-edit-distance Japanese typo variants (`typo.rs`) using Explorer + CharLM
    /// Mode 1 comparison with strict clean-input guards (`RepairEvidence`).
    /// Reading-only calls (`allow_promote = false`) ALWAYS pass `RepairEvidence::Manual` so
    /// unverified repairs stay manual choices at Rank #2+.
    pub(crate) fn expand_readings(
        &mut self,
        norm: &str,
        req: &ConvertRequest,
        variants: &[(String, EditKind, f32)],
        pool: &mut CandidatePool,
    ) {
        self.evaluate_typo_variants(norm, req, variants, pool, false);
    }

    /// Fast (< 0.5 ms) lexical lattice fallback over `variants` when `VerifyCorrection` already
    /// evaluated `variants` neurally and only an unpromoted unknown-katakana fallback remains.
    pub(crate) fn expand_readings_lexical(
        &self,
        norm: &str,
        req: &ConvertRequest,
        variants: &[(String, EditKind, f32)],
        pool: &mut CandidatePool,
    ) {
        let base_score = -12.0;
        let personal = self.lexical.personal_for(req.private);
        let aligner =
            crate::reading_cursor::ReadingAligner::new(&self.lexical.kanji, personal.as_deref());
        let eligible = crate::reading_cursor::ReadingAligner::correction_eligible(norm);
        for (variant, kind, penalty) in variants.iter().take(6) {
            let cands = self.lattice_candidates(variant, req, false, 2, base_score - penalty);
            if let Some(best) = cands.into_iter().next() {
                if !best.text.is_empty() && !is_noisy_lexicon_surface(&best.text, variant) {
                    let edit_verified = eligible && aligner.verifies_repair(norm, &best.text);
                    pool.add_repair(
                        CandidateItem {
                            text: best.text,
                            source: "lexicon_typo".into(),
                            score: best.score,
                            edit_kind: *kind,
                            reading_verified: edit_verified,
                        },
                        None,
                        RepairEvidence::Manual,
                    );
                }
            }
        }
    }

    fn evaluate_typo_variants(
        &mut self,
        norm: &str,
        req: &ConvertRequest,
        variants: &[(String, EditKind, f32)],
        pool: &mut CandidatePool,
        allow_promote: bool,
    ) -> bool {
        let Some(primary) = pool.primary_exact().cloned() else {
            return false;
        };
        if variants.is_empty() || self.is_aborted() || norm.chars().count() < 2 {
            return false;
        }
        let (left, right) = if req.private {
            (String::new(), String::new())
        } else {
            (
                Self::sanitize_left_context(&req.left_context, 32),
                Self::sanitize_right_context(&req.left_context, 24),
            )
        };
        let gate = self.scoped_gate(req.budget_ms.min(1000));

        // Clean-primary fast path: if the primary exact conversion already produced a fluent
        // Kanji conversion (`primary.text != norm`, contains Kanji, no unknown katakana runs)
        // with strong CharLM transitions (e.g. `今日はいい天気`, `普通に寝落ちしてただけだった`,
        // `タイヤの空気圧とブレーキの効きを見る`), skip running 5-6 redundant Fast neural decodes
        // over typo variants (~50-260 ms saved). Pure-kana surfaces (`こんにちわ`, `しゅみれーしょん`)
        // always bypass this skip so orthographic repairs (`こんにちは`, `シミュレーション`) still run.
        const CLEAN_PRIMARY_MIN_CHAR_LP: f32 = -6.8;
        const CLEAN_PRIMARY_MEAN_LP: f32 = -3.8;
        let has_kanji = primary
            .text
            .chars()
            .any(|c| matches!(c, '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}'));
        if has_kanji
            && right.is_empty()
            && primary.text != norm
            && !has_unknown_katakana_run(&self.lexical.lexicon, &primary.text)
        {
            if let Ok(primary_sc) = self
                .neural
                .charlm()
                .score_candidates_with_min_char_gated(&left, &[primary.text.as_str()], &gate)
            {
                let (sum, min_lp) = primary_sc[0];
                let mean_lp = (sum / primary.text.chars().count().max(1) as f64) as f32;
                if min_lp > CLEAN_PRIMARY_MIN_CHAR_LP && mean_lp > CLEAN_PRIMARY_MEAN_LP {
                    return false;
                }
            }
        }

        // Collect up to 6 distinct repaired candidate surfaces across top typo readings.
        // Use `DecodeMode::Fast` (~3-5 ms per variant) so multi-variant typo checks stay fast.
        let mut candidates: Vec<(String, EditKind, f32)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        seen.insert(primary.text.clone());
        for (variant, kind, penalty) in variants.iter().take(6) {
            if gate.check().is_err() {
                break;
            }
            let Ok(res) = self.neural.convert(
                variant,
                &left,
                &right,
                &[],
                &self.lexical.lexicon,
                &self.tankanji,
                &self.lexicons,
                DecodeMode::Fast,
                2,
                &gate,
            ) else {
                continue;
            };
            if let Some(best) = res.candidates.first() {
                if !best.text.is_empty()
                    && !is_noisy_lexicon_surface(&best.text, variant)
                    && seen.insert(best.text.clone())
                {
                    candidates.push((best.text.clone(), *kind, *penalty));
                }
            }
        }
        if candidates.is_empty() || gate.check().is_err() {
            return false;
        }

        // Compare primary vs all repaired candidates in ONE CharLM Mode 1 pass.
        let mut texts: Vec<&str> = Vec::with_capacity(1 + candidates.len());
        texts.push(primary.text.as_str());
        for (t, _, _) in &candidates {
            texts.push(t.as_str());
        }
        let Ok(scored) = self
            .neural
            .charlm()
            .score_candidates_with_min_char_gated(&left, &texts, &gate)
        else {
            return false;
        };
        let right_scores = if !right.is_empty() {
            self.neural
                .score_right_context(&left, &right, &texts, &gate)
                .ok()
        } else {
            None
        };
        let base_total = scored[0].0
            + right_scores
                .as_ref()
                .map_or(0.0, |rs| DEFAULT_W_RIGHT * rs[0]);

        let personal = self.lexical.personal_for(req.private);
        let aligner =
            crate::reading_cursor::ReadingAligner::new(&self.lexical.kanji, personal.as_deref());
        let eligible = crate::reading_cursor::ReadingAligner::correction_eligible(norm);
        let mut any_promoted = false;
        for (idx, (text, kind, penalty)) in candidates.into_iter().enumerate() {
            let (cand_lm, min_char_logp) = scored[idx + 1];
            let cand_total = cand_lm
                + right_scores
                    .as_ref()
                    .map_or(0.0, |rs| DEFAULT_W_RIGHT * rs[idx + 1]);
            let nat_gain = (cand_total - base_total) as f32 - penalty;
            let splits_particle = aligner.splits_particle_ending(norm, &text);
            let edit_verified = eligible
                && (aligner.verifies_repair(norm, &text)
                    || matches!(
                        kind,
                        EditKind::Dakuten
                            | EditKind::SmallKana
                            | EditKind::SingleNOmission
                            | EditKind::CommonSlip
                            | EditKind::ParticleSlip
                            | EditKind::TrailingSlip
                    ));
            // Gemination (`っ`) edits (`がこう/がっこう`, `しましった/しました`, `なて/なって`)
            // stay manual Rank #2+ choices unless the exact candidate is severely broken
            // (e.g. `けんさくけかをひょうじする` -> `検索消化を表示する` vs `検索結果を表示する`).
            let can_auto_promote = allow_promote
                && edit_verified
                && !splits_particle
                && (kind != EditKind::SmallKana || nat_gain >= 10.5);
            let evidence = if can_auto_promote {
                RepairEvidence::Neural(NeuralRepairEvidence {
                    nat_gain,
                    min_char_logp,
                    edit_verified: true,
                })
            } else {
                RepairEvidence::Manual
            };
            let led = pool.add_repair(
                CandidateItem {
                    text,
                    source: "kaeru_neural_typo".into(),
                    score: primary.score + nat_gain,
                    edit_kind: kind,
                    reading_verified: edit_verified,
                },
                Some(nat_gain),
                evidence,
            );
            any_promoted |= led;
        }
        any_promoted
    }

    pub(crate) fn compare_naturalness_delta(
        &mut self,
        left_context: &str,
        base: &str,
        candidate: &str,
    ) -> Option<f32> {
        let left = Self::sanitize_left_context(left_context, 32);
        let right = Self::sanitize_right_context(left_context, 24);
        let gate = self.scoped_gate(120);
        let texts = [base, candidate];
        let mut scores = self.neural.score_candidates(&left, &texts, true, &gate).ok()?;
        if !right.is_empty() {
            if let Ok(rc) = self.neural.score_right_context(&left, &right, &texts, &gate) {
                scores[0] += DEFAULT_W_RIGHT * rc[0];
                scores[1] += DEFAULT_W_RIGHT * rc[1];
            }
        }
        let delta = (scores[1] - scores[0]) as f32;
        delta.is_finite().then_some(delta)
    }

    /// Pure CharLM contextual disambiguation for short words/clauses (`2..=5` chars) with
    /// non-empty `left_context`, rescuing lexicon homophones (`牡蠣`, `箸`, `県下も`) that
    /// Explorer's static unigram prior or unterminated prefix probability can under-rank.
    pub(crate) fn rescore_short_contextual_homophones(
        &mut self,
        norm: &str,
        left_context: &str,
        exact_beams: &mut Vec<CandidateItem>,
    ) {
        let norm_chars = norm.chars().count();
        let left = Self::sanitize_left_context(left_context, 32);
        let right = Self::sanitize_right_context(left_context, 24);
        if left.chars().count() < 2
            || !(2..=5).contains(&norm_chars)
            || exact_beams.is_empty()
            || !right.is_empty()
            || self.is_aborted()
        {
            return;
        }
        let mut shortlist: Vec<String> = Vec::with_capacity(12);
        let exact_vocab: HashSet<String> = if norm_chars <= 3 {
            self.lexical
                .lexicon
                .exact_lookup(norm, 32)
                .into_iter()
                .map(|e| e.surface)
                .collect()
        } else {
            HashSet::new()
        };
        for (idx, item) in exact_beams.iter().take(5).enumerate() {
            // Skip bare single-kanji kun-yomi verb stems from `words.klex` (e.g. `はし -> 走`
            // at cost 18299) and unattested 2-char compound splits (e.g. `はし -> は子`) that
            // are not standalone entries in `vocab_trie`.
            let is_unattested_for_homophone = !exact_vocab.is_empty()
                && !exact_vocab.contains(&item.text)
                && ((norm_chars <= 2 && idx > 0 && item.text != norm)
                    || (norm_chars <= 3
                        && item.text.chars().count() == 1
                        && item.text.chars().all(crate::reading_cursor::is_kanji)));
            if !item.text.is_empty()
                && !is_unattested_for_homophone
                && !shortlist.contains(&item.text)
            {
                shortlist.push(item.text.clone());
            }
        }
        let (t1_kanji, _, _) = self.ordered_lexicon_homophones(norm, 12, 12500);
        for (surf, _) in t1_kanji.into_iter().take(6) {
            if !shortlist.contains(&surf) {
                shortlist.push(surf);
            }
        }
        if shortlist.len() < 2 {
            return;
        }
        let gate = self.scoped_gate(120);
        let raw_refs: Vec<&str> = shortlist.iter().map(String::as_str).collect();
        let Ok(m1) = self.neural.score_candidates(&left, &raw_refs, false, &gate) else {
            return;
        };
        let m1_prior = self
            .neural
            .score_candidates("", &raw_refs, false, &gate)
            .ok();
        // Every candidate in `shortlist` is already a verified exact reading of `norm`; rank by
        // contextual log-prob plus pure Bayesian PMI lift `log P(c|left) - log P(c)` so static
        // unigram priors (`喧嘩` vs `県下`, `カキ` vs `牡蠣`) do not drown strong left context.
        let pmi_of = |i: usize| -> f64 {
            m1_prior
                .as_ref()
                .map_or(0.0, |p| (m1[i] - p[i]).clamp(-4.0, 10.0))
        };
        let combined = |i: usize| -> f64 { m1[i] + pmi_of(i) };
        let base_sc = combined(0);
        let base_has_kanji = shortlist[0]
            .chars()
            .any(crate::reading_cursor::is_kanji);
        let base_is_pure_hira = shortlist[0] == norm;
        let mut best_idx = 0usize;
        let mut best_sc = base_sc;
        for (i, cand) in shortlist.iter().enumerate().skip(1) {
            let cand_is_pure_hira = cand.chars().all(|c| ('\u{3041}'..='\u{3096}').contains(&c));
            if base_has_kanji && cand_is_pure_hira {
                continue;
            }
            let sc = combined(i);
            if sc.is_finite() && sc > best_sc {
                best_sc = sc;
                best_idx = i;
            }
        }
        // When `exact_beams[0]` collapsed to pure hiragana because of a cross-boundary particle
        // continuation (e.g. `ご飯を食べるために` + `はし` -> `ためには...`), prefer a semantically
        // selected Kanji homophone (`箸`) that shows strong positive PMI and clearly beats other Kanji.
        let mut promote_idx = if best_idx > 0 && (best_sc - base_sc) >= 0.5 {
            Some(best_idx)
        } else {
            None
        };
        if promote_idx.is_none() && base_is_pure_hira {
            let mut best_kanji: Option<(usize, f64)> = None;
            let mut second_kanji = f64::NEG_INFINITY;
            for (i, cand) in shortlist.iter().enumerate().skip(1) {
                if !cand.chars().any(crate::reading_cursor::is_kanji) {
                    continue;
                }
                let sc = combined(i);
                if !sc.is_finite() {
                    continue;
                }
                match best_kanji {
                    Some((_, bsc)) if sc > bsc => {
                        second_kanji = bsc;
                        best_kanji = Some((i, sc));
                    }
                    None => best_kanji = Some((i, sc)),
                    _ if sc > second_kanji => second_kanji = sc,
                    _ => {}
                }
            }
            if let Some((ki, ksc)) = best_kanji {
                if pmi_of(ki) >= 1.5 && (ksc - second_kanji) >= 1.0 && (ksc - base_sc) >= -3.0 {
                    promote_idx = Some(ki);
                }
            }
        }
        if let Some(win_idx) = promote_idx.filter(|_| !self.is_aborted()) {
            let winner = shortlist[win_idx].clone();
            if let Some(pos) = exact_beams.iter().position(|c| c.text == winner) {
                exact_beams[..=pos].rotate_right(1);
            } else {
                let top_score = exact_beams[0].score;
                exact_beams.insert(
                    0,
                    CandidateItem {
                        text: winner,
                        source: "neural_beam".into(),
                        score: top_score + 0.25,
                        edit_kind: EditKind::Exact,
                        reading_verified: true,
                    },
                );
            }
        }
    }

    pub(crate) fn lattice_candidates(
        &self,
        norm: &str,
        req: &ConvertRequest,
        allow_typos: bool,
        max_candidates: usize,
        base_score: f32,
    ) -> Vec<CandidateItem> {
        let personal = self.lexical.personal_for(req.private);
        let builder = LatticeBuilder::new(&self.lexical.lexicon, personal.as_deref());
        let paths = builder.generate_nbest(norm, max_candidates + 4, allow_typos);
        paths
            .into_iter()
            .filter(|p| !is_noisy_lexicon_surface(&p.surface, norm))
            .take(max_candidates)
            .enumerate()
            .map(|(i, p)| CandidateItem {
                text: p.surface,
                source: "lexicon_lattice".into(),
                score: base_score - (i as f32) * 0.25 - p.typo_penalty,
                edit_kind: p.edit_kind,
                reading_verified: true,
            })
            .collect()
    }

    /// Frequency-ordered single-kanji familiarity rank using CharLM's 8,192 vocab table
    /// (zero hardcoded character tables, +0 MiB RAM).
    fn single_kanji_freq_key(&self, ch: char) -> (u8, u32) {
        if let Some(id) = self.neural.charlm().vocab_id(ch) {
            return (0, id as u32);
        }
        (1, ch as u32)
    }

    pub(crate) fn ordered_tankanji_candidates(
        &self,
        reading: &str,
        base_score: f32,
    ) -> (Vec<CandidateItem>, Vec<CandidateItem>) {
        let (primary_chars, secondary_chars) =
            rank_tankanji_candidates(&self.tankanji, reading, |ch| self.single_kanji_freq_key(ch));
        let to_items = |chars: Vec<char>, offset: f32| -> Vec<CandidateItem> {
            chars
                .into_iter()
                .enumerate()
                .map(|(i, ch)| CandidateItem {
                    text: ch.to_string(),
                    source: "tankanji".into(),
                    score: offset - (i as f32) * 0.01,
                    edit_kind: EditKind::Exact,
                    reading_verified: true,
                })
                .collect()
        };
        (
            to_items(primary_chars, base_score),
            to_items(secondary_chars, base_score - 4.0),
        )
    }

    pub(crate) fn ordered_lexicon_homophones(
        &self,
        reading: &str,
        limit: usize,
        max_cost: i16,
    ) -> (Vec<(String, i16)>, Vec<String>, Vec<String>) {
        let mut tier1_common_kanji: Vec<(String, i16)> = Vec::new();
        let mut tier1_rare_kanji = Vec::new();
        let mut tier2_kana = Vec::new();
        let mut tier3_proper_other = Vec::new();
        let mut seen = HashSet::new();
        const COMMON_VOCAB_CUTOFF: u32 = 4500;
        let is_kanji = |c: char| matches!(c, '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}');
        let has_kanji = |s: &str| s.chars().any(is_kanji);
        for entry in self.lexical.lexicon.exact_lookup(reading, limit.max(64)) {
            if entry.cost > max_cost
                || is_noisy_lexicon_surface(&entry.surface, reading)
                || !seen.insert(entry.surface.clone())
            {
                continue;
            }
            if entry.pos_cat != 2 && has_kanji(&entry.surface) {
                let mut chs = entry.surface.chars();
                let is_common_kanji = match (chs.next(), chs.next()) {
                    (Some(c), None) => {
                        let (is_rare, tok_id) = self.single_kanji_freq_key(c);
                        (self.tankanji.is_joyo_reading(reading, c) && entry.cost <= 9800)
                            || (is_rare == 0 && tok_id <= 2000 && entry.cost <= 9200)
                            || (is_rare == 0
                                && tok_id <= COMMON_VOCAB_CUTOFF
                                && entry.cost <= 6800)
                    }
                    _ => {
                        entry.cost <= 9500
                            && entry.surface.chars().all(|c| {
                                if !is_kanji(c) {
                                    return true;
                                }
                                let (is_rare, _) = self.single_kanji_freq_key(c);
                                is_rare == 0
                            })
                    }
                };
                if is_common_kanji {
                    tier1_common_kanji.push((entry.surface, entry.cost));
                } else {
                    tier1_rare_kanji.push(entry.surface);
                }
            } else if entry.pos_cat != 2 && !entry.surface.chars().any(|c| c.is_ascii_alphabetic())
            {
                tier2_kana.push(entry.surface);
            } else {
                tier3_proper_other.push(entry.surface);
            }
        }
        tier1_rare_kanji.extend(tier3_proper_other);
        (tier1_common_kanji, tier2_kana, tier1_rare_kanji)
    }

    /// Re-orders common lexicon homophones by unigram CharLM fluency and demotes extreme archaic
    /// high-cost outliers (`cost >= 6500`) into the tail bucket using a single batched pass bounded
    /// by the active request gate (`self.scoped_gate(budget_ms)`).
    pub(crate) fn rank_and_filter_common_homophones(
        &self,
        t1: Vec<(String, i16)>,
        budget_ms: u32,
    ) -> Result<(Vec<String>, Vec<String>), String> {
        let needs_scoring = t1.len() >= 2 && t1.iter().any(|(_, cost)| *cost >= 6500);
        if !needs_scoring {
            return Ok((t1.into_iter().map(|(s, _)| s).collect(), Vec::new()));
        }
        let split = t1.len().min(16);
        let (head, tail) = t1.split_at(split);
        let refs: Vec<&str> = head.iter().map(|(s, _)| s.as_str()).collect();
        let gate = self.scoped_gate(budget_ms);
        let scores = match self.neural.score_candidates("", &refs, false, &gate) {
            Ok(sc) => sc,
            Err(NeuralError::Cancelled) => return Err("cancelled".into()),
            Err(NeuralError::DeadlineExceeded) => {
                crate::release_metrics::record_deadline(Some(Instant::now()));
                return Ok((t1.into_iter().map(|(s, _)| s).collect(), Vec::new()));
            }
            Err(_) => {
                return Ok((t1.into_iter().map(|(s, _)| s).collect(), Vec::new()));
            }
        };

        let mut best_score = f64::NEG_INFINITY;
        let mut best_chars = 1usize;
        let mut best_mean_logp = f64::NEG_INFINITY;
        for ((surf, _), &sc) in head.iter().zip(&scores) {
            if sc.is_finite() {
                let chars = surf.chars().count().max(1);
                let mean = sc / (chars as f64);
                if sc > best_score {
                    best_score = sc;
                    best_chars = chars;
                }
                if mean > best_mean_logp {
                    best_mean_logp = mean;
                }
            }
        }
        if !best_score.is_finite() {
            return Ok((t1.into_iter().map(|(s, _)| s).collect(), Vec::new()));
        }

        let mut kept: Vec<(String, i16, f64)> = Vec::with_capacity(head.len());
        let mut demoted: Vec<String> = Vec::new();
        for ((surf, cost), &sc) in head.iter().zip(&scores) {
            let chars = surf.chars().count().max(1);
            let mean = if sc.is_finite() {
                sc / (chars as f64)
            } else {
                f64::NEG_INFINITY
            };
            let is_archaic_outlier = *cost >= 6500
                && sc.is_finite()
                && sc < best_score - 5.5
                && (mean < best_mean_logp - 1.5
                    || (chars >= 2 && best_chars == 1 && sc < best_score - 6.0));
            if is_archaic_outlier {
                demoted.push(surf.clone());
            } else {
                kept.push((surf.clone(), *cost, sc));
            }
        }
        kept.sort_by(|a, b| {
            b.2.total_cmp(&a.2)
                .then_with(|| a.1.cmp(&b.1))
        });
        let mut common: Vec<String> = kept.into_iter().map(|(s, _, _)| s).collect();
        common.extend(tail.iter().map(|(s, _)| s.clone()));
        Ok((common, demoted))
    }

    pub fn segment_and_candidates(
        &self,
        reading: &str,
        surface: &str,
        private: bool,
        max_per_seg: usize,
    ) -> impl ExactSizeIterator<Item = (String, String, Vec<CandidateItem>)> + '_ {
        let personal = self.lexical.personal_for(private);
        let segs = crate::segmenter::segment_surface(
            reading,
            surface,
            &self.lexical.kanji,
            personal.as_deref(),
        );
        let limit = max_per_seg.clamp(4, 64);
        const PARTICLES: &[&str] = &[
            "から", "まで", "ので", "けど", "より", "など", "では", "には", "とは", "ても",
            "でも", "は", "が", "を", "に", "で", "と", "の", "へ", "も", "て", "ば", "し", "か",
            "ね", "よ",
        ];

        struct StemInfo {
            stem: String,
            part: &'static str,
            st1: Vec<(String, i16)>,
            st2: Vec<String>,
            st3: Vec<String>,
        }

        struct PreparedSeg {
            seg_r: String,
            seg_s: String,
            norm_r: String,
            t1: Vec<(String, i16)>,
            t2: Vec<String>,
            t3: Vec<String>,
            stem_info: Option<StemInfo>,
        }

        let mut prepared: Vec<PreparedSeg> = Vec::with_capacity(segs.len());
        let mut batch_surfaces: Vec<String> = Vec::new();
        let mut batch_seen: HashSet<String> = HashSet::new();
        let mut collect_for_batch = |list: &[(String, i16)]| {
            if list.len() >= 2 && list.iter().any(|(_, c)| *c >= 6500) {
                for (surf, _) in list.iter().take(6) {
                    if batch_surfaces.len() >= 16 {
                        break;
                    }
                    if batch_seen.insert(surf.clone()) {
                        batch_surfaces.push(surf.clone());
                    }
                }
            }
        };

        for (seg_r, seg_s) in segs {
            let norm_r = normalize_hiragana(&seg_r);
            let (t1, t2, t3) = self.ordered_lexicon_homophones(&norm_r, limit.max(64), 12500);
            collect_for_batch(&t1);
            let mut stem_info = None;
            for &part in PARTICLES {
                if let Some(stem) = norm_r.strip_suffix(part) {
                    if !stem.is_empty() {
                        let (st1, st2, st3) =
                            self.ordered_lexicon_homophones(stem, limit.max(48), 11500);
                        collect_for_batch(&st1);
                        stem_info = Some(StemInfo {
                            stem: stem.to_string(),
                            part,
                            st1,
                            st2,
                            st3,
                        });
                        break;
                    }
                }
            }
            prepared.push(PreparedSeg {
                seg_r,
                seg_s,
                norm_r,
                t1,
                t2,
                t3,
                stem_info,
            });
        }

        // Single batched CharLM unigram pass across ALL segments (at most 1 call, <= 16 surfaces).
        let score_map: std::collections::HashMap<String, f64> = if !batch_surfaces.is_empty() {
            let refs: Vec<&str> = batch_surfaces.iter().map(String::as_str).collect();
            let gate = self.scoped_gate(120);
            match self.neural.score_candidates("", &refs, false, &gate) {
                Ok(scores) => batch_surfaces.into_iter().zip(scores).collect(),
                Err(_) => std::collections::HashMap::new(),
            }
        } else {
            std::collections::HashMap::new()
        };

        let partition_by_scores = |list: Vec<(String, i16)>| -> (Vec<String>, Vec<String>) {
            if score_map.is_empty() || list.len() < 2 {
                return (list.into_iter().map(|(s, _)| s).collect(), Vec::new());
            }
            let mut best_sc = f64::NEG_INFINITY;
            let mut best_chars = 1usize;
            let mut best_mean = f64::NEG_INFINITY;
            for (s, _) in &list {
                if let Some(&sc) = score_map.get(s) {
                    if sc.is_finite() {
                        let chars = s.chars().count().max(1);
                        let m = sc / (chars as f64);
                        if sc > best_sc {
                            best_sc = sc;
                            best_chars = chars;
                        }
                        best_mean = best_mean.max(m);
                    }
                }
            }
            if !best_sc.is_finite() {
                return (list.into_iter().map(|(s, _)| s).collect(), Vec::new());
            }
            let mut common = Vec::new();
            let mut demoted = Vec::new();
            for (s, cost) in list {
                if cost >= 6500 {
                    if let Some(&sc) = score_map.get(&s) {
                        let chars = s.chars().count().max(1);
                        let m = sc / (chars as f64);
                        if sc.is_finite()
                            && sc < best_sc - 5.5
                            && (m < best_mean - 1.5
                                || (chars >= 2 && best_chars == 1 && sc < best_sc - 6.0))
                        {
                            demoted.push(s);
                            continue;
                        }
                    }
                }
                common.push(s);
            }
            (common, demoted)
        };

        let results: Vec<(String, String, Vec<CandidateItem>)> = prepared
            .into_iter()
            .map(|seg| {
                let mut pool = CandidatePool::new();
                pool.push(
                    CandidateLayer::PrimaryExact,
                    CandidateItem {
                        text: seg.seg_s.clone(),
                        source: "neural_beam".into(),
                        score: 0.0,
                        edit_kind: EditKind::Exact,
                        reading_verified: true,
                    },
                );
                if let Some(p) = &personal {
                    for hit in p.exact_matches(&seg.norm_r) {
                        pool.push(
                            CandidateLayer::PersonalExact,
                            CandidateItem {
                                text: hit.surface,
                                source: hit.source.into(),
                                score: hit.boost,
                                edit_kind: EditKind::Exact,
                                reading_verified: true,
                            },
                        );
                    }
                }
                for (layer, rw) in
                    crate::rewriters::run_rewriters(&seg.norm_r, &self.config.rewriters)
                {
                    pool.push(layer, rw);
                }
                let (t1_common, t1_demoted) = partition_by_scores(seg.t1);
                for (i, surf) in t1_common.into_iter().enumerate() {
                    pool.push(
                        CandidateLayer::LexiconCommonKanji,
                        CandidateItem {
                            text: surf,
                            source: "lexicon_exact".into(),
                            score: -1.0 - (i as f32) * 0.05,
                            edit_kind: EditKind::Exact,
                            reading_verified: true,
                        },
                    );
                }
                if let Some(StemInfo {
                    stem,
                    part,
                    st1,
                    st2,
                    st3,
                }) = seg.stem_info
                {
                    if self.config.rewriters.number_format {
                        for (i, surf) in crate::rewriters::japanese_counter_candidates(&stem)
                            .into_iter()
                            .enumerate()
                        {
                            pool.push(
                                CandidateLayer::ContextualAltsAndRewrites,
                                CandidateItem {
                                    text: format!("{surf}{part}"),
                                    source: "rewriter".into(),
                                    score: -1.5 - (i as f32) * 0.05,
                                    edit_kind: EditKind::Exact,
                                    reading_verified: true,
                                },
                            );
                        }
                    }
                    let (st1_common, st1_demoted) = partition_by_scores(st1);
                    for (i, surf) in st1_common.into_iter().enumerate() {
                        pool.push(
                            CandidateLayer::LexiconCommonKanji,
                            CandidateItem {
                                text: format!("{surf}{part}"),
                                source: "lexicon_stem".into(),
                                score: -2.0 - (i as f32) * 0.05,
                                edit_kind: EditKind::Exact,
                                reading_verified: true,
                            },
                        );
                    }
                    for (i, surf) in st2
                        .into_iter()
                        .chain(st1_demoted)
                        .chain(st3)
                        .enumerate()
                    {
                        pool.push(
                            CandidateLayer::KanaAndProperTail,
                            CandidateItem {
                                text: format!("{surf}{part}"),
                                source: "lexicon_stem".into(),
                                score: -15.0 - (i as f32) * 0.05,
                                edit_kind: EditKind::Exact,
                                reading_verified: true,
                            },
                        );
                    }
                    if stem.chars().count() <= 4 {
                        let (tk_primary, tk_secondary) =
                            self.ordered_tankanji_candidates(&stem, -8.0);
                        for tk in tk_primary {
                            pool.push(
                                CandidateLayer::RankedTankanji,
                                CandidateItem {
                                    text: format!("{}{part}", tk.text),
                                    source: "tankanji_stem".into(),
                                    score: tk.score,
                                    edit_kind: EditKind::Exact,
                                    reading_verified: true,
                                },
                            );
                        }
                        for tk in tk_secondary {
                            pool.push(
                                CandidateLayer::KanaAndProperTail,
                                CandidateItem {
                                    text: format!("{}{part}", tk.text),
                                    source: "tankanji_stem".into(),
                                    score: tk.score,
                                    edit_kind: EditKind::Exact,
                                    reading_verified: true,
                                },
                            );
                        }
                    }
                }
                if seg.norm_r.chars().count() <= 6 {
                    let (tk_primary, tk_secondary) =
                        self.ordered_tankanji_candidates(&seg.norm_r, -12.0);
                    for tk in tk_primary {
                        pool.push(CandidateLayer::RankedTankanji, tk);
                    }
                    for tk in tk_secondary {
                        pool.push(CandidateLayer::KanaAndProperTail, tk);
                    }
                }
                for (i, surf) in seg
                    .t2
                    .into_iter()
                    .chain(t1_demoted)
                    .chain(seg.t3)
                    .enumerate()
                {
                    pool.push(
                        CandidateLayer::KanaAndProperTail,
                        CandidateItem {
                            text: surf,
                            source: "lexicon_exact".into(),
                            score: -16.0 - (i as f32) * 0.05,
                            edit_kind: EditKind::Exact,
                            reading_verified: true,
                        },
                    );
                }
                for lit in [seg.norm_r.clone(), to_katakana(&seg.norm_r)] {
                    pool.push(
                        CandidateLayer::GuaranteedLiterals,
                        CandidateItem {
                            text: lit,
                            source: "literal".into(),
                            score: -20.0,
                            edit_kind: EditKind::Exact,
                            reading_verified: true,
                        },
                    );
                }
                let (cands, _) = pool.finalize(limit);
                (seg.seg_r, seg.seg_s, cands)
            })
            .collect();
        results.into_iter()
    }

    pub(crate) fn has_tail_kata_corruption(text: &str) -> bool {
        let chars: Vec<char> = text.chars().collect();
        if chars.len() < 3 {
            return false;
        }
        let is_kata = |c: char| ('\u{30A1}'..='\u{30F6}').contains(&c);
        let is_hira = |c: char| ('\u{3041}'..='\u{3096}').contains(&c);
        let mut tail_kata = 0usize;
        for &c in chars.iter().rev() {
            if is_kata(c) {
                tail_kata += 1;
            } else {
                break;
            }
        }
        (1..=2).contains(&tail_kata) && is_hira(chars[chars.len() - tail_kata - 1])
    }

    /// Post-commit retroactive context verification (`before + candidate + right_context`)
    /// using CharLM Mode 1 + right-context scoring.
    pub fn check_retroactive_fix(
        &mut self,
        before_prev: &str,
        prev_reading: &str,
        prev_committed: &str,
        prev_alternatives: &[String],
        right_context: &str,
        min_margin: f32,
    ) -> Option<RetroactiveFix> {
        let old_s = prev_committed.trim();
        let right_s = right_context.trim();
        if old_s.is_empty()
            || right_s.chars().count() < 2
            || prev_alternatives.is_empty()
            || old_s.chars().count() > 24
            || right_s.chars().count() > 32
        {
            return None;
        }
        let mut cands: Vec<String> = Vec::with_capacity(9);
        cands.push(old_s.to_string());
        let old_has_kanji = old_s.chars().any(crate::reading_cursor::is_kanji);
        for alt in prev_alternatives {
            let a = alt.trim();
            if a.is_empty()
                || a == old_s
                || a == prev_reading
                || a.chars().count() > 24
                || cands.iter().any(|x| x == a)
            {
                continue;
            }
            let alt_is_pure_kana = a
                .chars()
                .all(|c| ('\u{3040}'..='\u{30ff}').contains(&c) || c == 'ー');
            if old_has_kanji && alt_is_pure_kana {
                continue;
            }
            cands.push(a.to_string());
            if cands.len() >= 9 {
                break;
            }
        }
        if cands.len() < 2 {
            return None;
        }

        let before_tail = Self::sanitize_left_context(before_prev, 32);
        let gate = self.scoped_gate(120);
        let refs: Vec<&str> = cands.iter().map(String::as_str).collect();
        let m1 = self.neural.score_candidates(&before_tail, &refs, false, &gate).ok()?;
        let rc = self
            .neural
            .score_right_context(&before_tail, right_s, &refs, &gate)
            .ok()?;

        let old_score = (m1[0] + DEFAULT_W_RIGHT * rc[0]) as f32;
        let mut best_idx = 0usize;
        let mut best_score = old_score;
        for i in 1..cands.len() {
            let total = (m1[i] + DEFAULT_W_RIGHT * rc[i]) as f32;
            if total > best_score {
                best_score = total;
                best_idx = i;
            }
        }
        let margin = best_score - old_score;
        if best_idx > 0 && margin.is_finite() && margin >= min_margin {
            Some(RetroactiveFix {
                reading: prev_reading.to_string(),
                old_surface: old_s.to_string(),
                new_surface: cands[best_idx].clone(),
                margin_nats: margin,
            })
        } else {
            None
        }
    }

    /// Contextually rerank lexical predictions with CharLM Mode 1 after typing pauses.
    pub fn predict(&mut self, req: &PredictRequest) -> Result<PredictResult, String> {
        let t0 = Instant::now();
        self.check_gate()?;
        let (mut candidates, protected) = self.lexical.collect(req);
        let pool = &mut candidates[protected..];
        let gate = self.scoped_gate(req.budget_ms);

        if !pool.is_empty() && !req.private && !req.left_context.is_empty() && gate.check().is_ok() {
            let left = Self::sanitize_left_context(&req.left_context, 32);
            let refs: Vec<&str> = pool.iter().map(|c| c.text.as_str()).collect();
            if let Ok(lm_scores) = self.neural.score_candidates(&left, &refs, false, &gate) {
                for (cand, lm) in pool.iter_mut().zip(lm_scores) {
                    let clen = cand.text.chars().count().max(1) as f32;
                    cand.score += (lm as f32) / clen.powf(0.75);
                }
                pool.sort_by(|a, b| b.score.total_cmp(&a.score));
            }
        }
        self.check_gate()?;
        Ok(PredictResult {
            candidates,
            elapsed_us: t0.elapsed().as_micros() as u64,
        })
    }

    /// Returns true when `(reading, top)` looks like an incomplete mid-word prefix fragment
    /// (e.g. `しんかんせ`/`しんかんせ`, `としょか`/`図書カ`, `けいたいでん`/`携帯電`, `こんに`/`こんに`)
    /// rather than a complete word (`して`, `ます`, `かって`, `構成`) or multi-morpheme phrase (`今日は`).
    /// Used exclusively for settled prediction popup ranking so Space conversion confidence is unaffected.
    pub fn is_incomplete_prefix(&self, reading: &str, top: Option<&str>) -> bool {
        self.lexical.is_incomplete_prefix(reading, top)
    }

    /// Non-generative popup prediction: collects lexical completions & continuation phrases
    /// and scores them in ONE CharLM Mode 1 Prefix-Trie pass (0% hallucination).
    pub fn predict_popup(
        &mut self,
        context: &str,
        reading: &str,
        converted: Option<&str>,
    ) -> Vec<Completion> {
        let left = Self::sanitize_left_context(context, 32);
        let norm = normalize_hiragana(reading);
        let gate = self.scoped_gate(140);
        if norm.is_empty() || gate.check().is_err() {
            return Vec::new();
        }

        let mut seen: HashSet<String> = HashSet::new();
        let mut out: Vec<Completion> = Vec::new();

        // 1. Lexical prefix completions from VocabTrie + PersonalIndex
        let mut lex_pool: Vec<String> = Vec::new();
        let (lex_items, _) = self.lexical.collect(&PredictRequest {
            prefix_reading: norm.clone(),
            left_context: left.clone(),
            private: false,
            limit: 10,
            budget_ms: 80,
        });
        for item in lex_items {
            if item.text != norm
                && !item.text.is_empty()
                && item.text.chars().count() <= 48
                && seen.insert(item.text.clone())
            {
                lex_pool.push(item.text);
            }
        }
        if !lex_pool.is_empty() {
            let refs: Vec<&str> = lex_pool.iter().map(String::as_str).collect();
            if let Ok(mean_lps) = self
                .neural
                .charlm()
                .score_candidates_mean_continuation_gated(&left, &refs, &gate)
            {
                for (text, mean_lp) in lex_pool.into_iter().zip(mean_lps) {
                    if mean_lp.is_finite() && mean_lp >= -2.2 {
                        out.push(Completion {
                            text,
                            mean_log_prob: mean_lp,
                        });
                    }
                }
            }
        }

        // 2. Attested continuations scored conditionally on `left + top` so CharLM judges
        //    only the grammatical/semantic naturalness of the appended suffix (0% hallucination).
        //    Skip appending boilerplate suffixes onto incomplete mid-word fragments (e.g. `しんかんせ`,
        //    `図書カ`, `こんに`) when real lexical prefix completions already exist.
        let allow_continuations = converted
            .is_some_and(|top| out.is_empty() || !self.is_incomplete_prefix(&norm, Some(top)));
        if let Some(top) = converted.filter(|s| !s.is_empty() && allow_continuations) {
            let mut suffixes: Vec<String> = Vec::new();
            let mut seen_suffix: HashSet<String> = HashSet::new();
            let mut push_suffix = |suffix: String| {
                let full_len = top.chars().count() + suffix.chars().count();
                if !suffix.is_empty()
                    && full_len <= 48
                    && !top.ends_with(&suffix)
                    && seen_suffix.insert(suffix.clone())
                {
                    suffixes.push(suffix);
                }
            };
            let personal = self.lexical.personal();
            for hit in personal.zero_query_predictions(top, 4) {
                push_suffix(hit.surface);
            }
            for &suffix in COMMON_CONTINUATION_SUFFIXES {
                push_suffix(suffix.to_owned());
            }
            suffixes.truncate(32);
            if !suffixes.is_empty() {
                let cont_ctx = format!("{left}{top}");
                let refs: Vec<&str> = suffixes.iter().map(String::as_str).collect();
                if let Ok(scores) = self.neural.score_candidates(&cont_ctx, &refs, false, &gate) {
                    for (suffix, sc) in suffixes.into_iter().zip(scores) {
                        let len = suffix.chars().count().max(1) as f32;
                        let mean_lp = (sc as f32) / len;
                        if mean_lp.is_finite() && mean_lp >= -1.8 {
                            let full = format!("{top}{suffix}");
                            if seen.insert(full.clone()) {
                                out.push(Completion {
                                    text: full,
                                    mean_log_prob: mean_lp,
                                });
                            }
                        }
                    }
                }
            }
        }

        out.sort_by(|a, b| b.mean_log_prob.total_cmp(&a.mean_log_prob));
        out.truncate(4);
        out
    }

    /// Non-generative Zero-Query next-phrase prediction (Invariant #5: zero free generation).
    /// Collects lexical/personal/common Japanese next phrases and reranks via CharLM Mode 1.
    pub fn predict_zero_query_neural(
        &mut self,
        left_context: &str,
        max_items: usize,
        budget_ms: u32,
    ) -> Vec<String> {
        if max_items == 0 || !crate::personal::can_trigger_zero_query(left_context) {
            return Vec::new();
        }
        let left_tail = Self::sanitize_left_context(left_context, 32);
        let jp_chars = left_tail
            .chars()
            .filter(|&c| {
                ('\u{3040}'..='\u{30ff}').contains(&c) || ('\u{4e00}'..='\u{9fff}').contains(&c)
            })
            .count();
        if jp_chars < 2 {
            return Vec::new();
        }
        let gate = self.scoped_gate(budget_ms.clamp(20, 180));
        if gate.check().is_err() {
            return Vec::new();
        }

        let mut pool: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut push = |s: &str| {
            let trimmed = s.trim();
            if (2..=12).contains(&trimmed.chars().count())
                && !left_tail.ends_with(trimmed)
                && seen.insert(trimmed.to_string())
            {
                pool.push(trimmed.to_string());
            }
        };

        for hit in self.lexical.personal().zero_query_predictions(&left_tail, 6) {
            push(&hit.surface);
        }
        for &phrase in COMMON_ZERO_QUERY_PHRASES {
            push(phrase);
        }
        if pool.is_empty() {
            return Vec::new();
        }

        let refs: Vec<&str> = pool.iter().map(String::as_str).collect();
        let Ok(scores) = self.neural.score_candidates(&left_tail, &refs, false, &gate) else {
            return Vec::new();
        };
        let mut ranked: Vec<(String, f32)> = pool
            .into_iter()
            .zip(scores)
            .filter_map(|(text, sc)| {
                let len = text.chars().count().max(1) as f32;
                let mean_lp = (sc as f32) / len;
                (mean_lp.is_finite() && mean_lp >= -1.10).then_some((text, mean_lp))
            })
            .collect();
        ranked.sort_by(|a, b| b.1.total_cmp(&a.1));
        ranked.into_iter().take(max_items).map(|(t, _)| t).collect()
    }

    /// Context-aware English prefix completion: collects lexicon + user-dict prefix matches
    /// and reranks them in ONE CharLM Mode 1 pass.
    pub fn predict_english_neural(
        &mut self,
        left_context: &str,
        prefix: &str,
        user_dict_words: &[&str],
        budget_ms: u32,
    ) -> Option<String> {
        let trimmed = prefix.trim();
        if trimmed.len() < 2
            || trimmed.len() > 24
            || !trimmed.bytes().all(|b| b.is_ascii_alphabetic())
        {
            return None;
        }
        if trimmed.len() <= 10 && trimmed.bytes().all(|b| b.is_ascii_uppercase()) {
            return None;
        }
        let gate = self.scoped_gate(budget_ms.clamp(20, 150));
        if gate.check().is_err() {
            return None;
        }
        let low_pfx = trimmed.to_ascii_lowercase();
        let mut pool: Vec<(String, f32)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        if let Some(eng) = &self.lexical.english {
            for (word, freq_score, _) in eng.predict_words_scored(left_context, &low_pfx, 12) {
                let low = word.to_ascii_lowercase();
                if low.len() > low_pfx.len() && seen.insert(low.clone()) {
                    pool.push((low, freq_score));
                }
            }
        }
        for &uw in user_dict_words {
            let low = uw.to_ascii_lowercase();
            if low.starts_with(&low_pfx) && low.len() > low_pfx.len() && seen.insert(low.clone()) {
                pool.push((low, 1.0));
            }
        }
        if pool.is_empty() {
            return None;
        }

        let mut left = Self::sanitize_left_context(left_context, 32);
        if !left.is_empty() && !left.ends_with(char::is_whitespace) {
            left.push(' ');
        }
        let refs: Vec<&str> = pool.iter().map(|(w, _)| w.as_str()).collect();
        let scores = self.neural.score_candidates(&left, &refs, false, &gate).ok()?;
        let (best_word, _) = pool
            .into_iter()
            .zip(scores)
            .map(|((w, prior), lm)| {
                let clen = w.chars().count().max(1) as f32;
                let total = (lm as f32) / clen.powf(0.65) + 0.12 * prior;
                (w, total)
            })
            .max_by(|a, b| a.1.total_cmp(&b.1))?;
        Some(crate::apply_word_case(trimmed, &best_word))
    }

    /// Converts an uppercase-started mixed ASCII+Japanese string (`AtoB` -> `AとB`, `Cgengo` -> `C言語`).
    pub fn convert_uppercase_mixed(
        &mut self,
        raw: &str,
        left_context: &str,
        private: bool,
    ) -> Vec<String> {
        let Some(segments) =
            crate::route_fsm::ConversionRouteFsm::decompose_uppercase_mixed_segments(
                raw,
                self.lexical.english.as_ref(),
            )
        else {
            return Vec::new();
        };
        let isolated_left = effective_mixed_left_context(private, left_context);
        let req = ConvertRequest {
            reading: raw.to_string(),
            left_context: isolated_left.clone(),
            raw_ascii: raw.to_string(),
            private,
            max_candidates: 4,
            budget_ms: 140,
            allow_typos: false,
        };
        let mut running_ctx = isolated_left;
        let mut per_seg: Vec<(bool, Vec<String>)> = Vec::with_capacity(segments.len());
        let mut failed = false;
        for seg in &segments {
            match seg {
                crate::route_fsm::MixedSegment::Ascii { raw_span, .. } => {
                    running_ctx.push_str(raw_span);
                    per_seg.push((true, vec![raw_span.clone()]));
                }
                crate::route_fsm::MixedSegment::Japanese { kana, .. } => {
                    match self.decode_pure_japanese_segment(&running_ctx, kana, &req) {
                        Ok(cands) if !cands.is_empty() => {
                            running_ctx.push_str(&cands[0]);
                            per_seg.push((false, cands));
                        }
                        Ok(_) => {
                            running_ctx.push_str(kana);
                            per_seg.push((false, vec![kana.clone()]));
                        }
                        Err(_) => {
                            failed = true;
                            break;
                        }
                    }
                }
            }
        }
        if failed || per_seg.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        let primary: String = per_seg
            .iter()
            .filter_map(|(_, c)| c.first().map(String::as_str))
            .collect();
        if !primary.is_empty() {
            out.push(primary);
        }
        if let Some((alt_idx, (_, alt_choices))) = per_seg
            .iter()
            .enumerate()
            .find(|(_, (is_ascii, c))| !is_ascii && c.len() > 1)
        {
            for alt in alt_choices.iter().skip(1).take(3) {
                let composed: String = per_seg
                    .iter()
                    .enumerate()
                    .map(|(idx, (_, c))| {
                        if idx == alt_idx {
                            alt.as_str()
                        } else {
                            c.first().map(String::as_str).unwrap_or("")
                        }
                    })
                    .collect();
                if !composed.is_empty() && !out.contains(&composed) {
                    out.push(composed);
                }
            }
        }
        out
    }
}

const COMMON_CONTINUATION_SUFFIXES: &[&str] = &[
    "です",
    "ます",
    "した",
    "して",
    "する",
    "ください",
    "お願いします",
    "ありがとうございます",
    "いいです",
    "いいですね",
    "良いです",
    "良いですね",
    "悪いです",
    "あります",
    "ありました",
    "ありません",
    "ありますね",
    "できます",
    "できました",
    "できません",
    "必要です",
    "大切です",
    "重要です",
    "多いです",
    "少ないです",
    "高いです",
    "低いです",
    "楽しみです",
    "気になります",
    "わかります",
];

const COMMON_ZERO_QUERY_PHRASES: &[&str] = &[
    "お願いします",
    "よろしくお願いいたします",
    "ありがとうございます",
    "ございます",
    "ください",
    "しました",
    "しています",
    "でした",
    "ですね",
    "でしょうか",
    "あります",
    "ありません",
    "思います",
    "わかります",
    "確認します",
    "承知しました",
];

/// Returns true if `surface` contains any contiguous katakana run (with at least one katakana
/// letter `'ァ'..='ヶ'`) that is NOT an attested katakana word in `lexicon` (e.g. `キプ`, `ヨテウ`,
/// `マシア`), while returning false for normal katakana loanwords (`タイヤ`, `ブレーキ`).
pub(crate) fn has_unknown_katakana_run(lexicon: &dyn LexiconProvider, surface: &str) -> bool {
    let is_kata_letter = |c: char| ('\u{30A1}'..='\u{30F6}').contains(&c);
    let is_kata_run = |c: char| is_kata_letter(c) || c == 'ー';
    let mut run = String::new();
    let check_run = |r: &str| -> bool {
        if r.is_empty() || !r.chars().any(is_kata_letter) {
            return false;
        }
        let hira = normalize_hiragana(r);
        !lexicon
            .exact_lookup(&hira, 8)
            .iter()
            .any(|e| e.surface == r && e.cost < 10_000)
    };
    for ch in surface.chars() {
        if is_kata_run(ch) {
            run.push(ch);
        } else if !run.is_empty() {
            if check_run(&run) {
                return true;
            }
            run.clear();
        }
    }
    check_run(&run)
}

/// Returns external `left_context` for mixed-segment conversion only when `private` is false,
/// ensuring callers never carry external editor context into `running_ctx` or `ConvertRequest`
/// during private-mode conversion.
#[inline]
pub(crate) fn effective_mixed_left_context(private: bool, left_context: &str) -> String {
    if private {
        String::new()
    } else {
        left_context.to_string()
    }
}

/// Pure single-kanji candidate ranking shared by `ConversionEngine::ordered_tankanji_candidates`.
///
/// Tier 0: Official Joyo Kanji standalone readings (`data/joyo_kanji.tsv` col 2) so
///   crowded 1/2-kana readings (`い`, `か`, `こう`) surface every official Joyo match
/// Splits single-kanji candidates into `(primary, secondary)`:
/// - `primary` (`CandidateLayer::RankedTankanji`):
///   - Tier 0: Official Joyo standalone readings (col 2, incl. OOV `𠮟`), sorted by `vocab_id + rank * 341`.
///   - Tier 1: Joyo col-3 readings & primary `rank <= 1` common in-vocab kanji (`freq_key <= 4500`,
///     incl. direct Itaiji `髙`/`﨑`/`齋`/`邊`), sorted by `(rank, freq_key)`.
///   - Tier 2: In-vocab non-kanji marks (`々`/`ゐ`).
/// - `secondary` (`CandidateLayer::KanaAndProperTail`):
///   - `rank >= 2` secondary/nanori/inferred readings, rare `freq_key > 4500`, and OOV non-Joyo kanji.
pub(crate) fn rank_tankanji_candidates(
    tankanji: &TankanjiIndex,
    reading: &str,
    mut freq_key_fn: impl FnMut(char) -> (u8, u32),
) -> (Vec<char>, Vec<char>) {
    let is_kanji_ideograph = |c: char| {
        matches!(
            c,
            '\u{4E00}'..='\u{9FFF}'
                | '\u{3400}'..='\u{4DBF}'
                | '\u{F900}'..='\u{FAFF}'
                | '\u{20000}'..='\u{2FA1F}'
        )
    };
    const RANK_STEP: u32 = 341;
    const OOV_JOYO_FREQ_KEY: u32 = 8_192;
    const COMMON_VOCAB_CUTOFF: u32 = 4500;
    let norm_reading = normalize_hiragana(reading);
    let joyo_official = tankanji.joyo_chars(&norm_reading);
    let mut primary: Vec<((u8, u32, u32), char)> = Vec::new();
    let mut secondary: Vec<((u8, u8, u32), char)> = Vec::new();

    for &(rank, ch) in tankanji.lookup_ranked(&norm_reading) {
        let (is_rare, freq_key) = freq_key_fn(ch);
        let is_joyo_official = joyo_official.contains(&ch);
        let is_joyo_any = tankanji.is_joyo_reading(&norm_reading, ch);
        if is_joyo_official && is_kanji_ideograph(ch) {
            let base = if is_rare == 0 {
                freq_key
            } else {
                OOV_JOYO_FREQ_KEY
            };
            primary.push((
                (
                    0u8,
                    base.saturating_add((rank as u32).saturating_mul(RANK_STEP)),
                    0,
                ),
                ch,
            ));
        } else if is_rare == 0
            && is_kanji_ideograph(ch)
            && (is_joyo_any || (rank <= 1 && freq_key <= COMMON_VOCAB_CUTOFF))
        {
            primary.push(((1u8, rank as u32, freq_key), ch));
        } else if is_rare == 0 && !is_kanji_ideograph(ch) {
            primary.push((
                (
                    2u8,
                    freq_key.saturating_add((rank as u32).saturating_mul(RANK_STEP)),
                    0,
                ),
                ch,
            ));
        } else {
            secondary.push(((is_rare, rank, freq_key), ch));
        }
    }
    primary.sort_unstable_by_key(|&(key, _)| key);
    secondary.sort_unstable_by_key(|&(key, _)| key);
    (
        primary.into_iter().map(|(_, ch)| ch).collect(),
        secondary.into_iter().map(|(_, ch)| ch).collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VocabTrie;

    fn test_predictor() -> LexicalPredictor<VocabTrie> {
        let mut kanji = b"KRUKLX01".to_vec();
        kanji.resize(24, 0);
        let mut vocab = b"KRUVOC01".to_vec();
        vocab.extend(1u32.to_le_bytes()); // Empty root node.
        vocab.resize(40, 0);
        LexicalPredictor::new(
            KanjiReadingsTable::from_bytes(kanji).unwrap(),
            VocabTrie::from_bytes(vocab).unwrap(),
            None,
        )
    }

    #[test]
    fn registered_completion_matches_the_whole_prefix_before_a_split_tail() {
        let lexical = test_predictor();
        let req = PredictRequest {
            prefix_reading: "あいのし".into(),
            left_context: String::new(),
            private: false,
            limit: 1,
            budget_ms: 0,
        };
        lexical.personal_mut().add_user_entry("し", "市");
        let top = || lexical.predict(&req).candidates.remove(0).text;
        assert_eq!(top(), "AIの市", "check completion from a registered suffix");
        lexical
            .personal_mut()
            .add_user_entry("あいのしんかについて", "AIの進化について");
        assert_eq!(
            top(),
            "AIの進化について",
            "check whole-prefix registration priority"
        );
    }

    #[test]
    fn lexical_prediction_keeps_context_and_observes_personal_updates_without_a_model() {
        let lexical = test_predictor();
        let mut req = PredictRequest {
            prefix_reading: "よろ".into(),
            left_context: "ご確認".into(),
            private: false,
            limit: 8,
            budget_ms: 0,
        };
        lexical.personal_mut().apply_learned_word("きょうと", "京都", 1, 0);
        let mut polite = PredictRequest {
            prefix_reading: "きょ".into(),
            left_context: "念のため".into(),
            private: false,
            limit: 8,
            budget_ms: 0,
        };
        assert!(!lexical
            .predict(&polite)
            .candidates
            .iter()
            .any(|c| c.text == "京都します"));
        lexical.personal_mut().clear_history();
        lexical
            .personal_mut()
            .apply_learned_word("きょうゆう", "共有", 1, 0);
        lexical.personal_mut().add_user_entry("きょう", "京");
        polite.limit = 1;
        assert_eq!(lexical.predict(&polite).candidates[0].text, "共有します");
        polite.private = true;
        assert!(!lexical
            .predict(&polite)
            .candidates
            .iter()
            .any(|c| c.source == "personal_compound"));
        polite.private = false;
        polite.left_context.clear();
        assert_eq!(lexical.predict(&polite).candidates[0].text, "共有");
        lexical.personal_mut().clear_history();
        let snapshot = lexical.personal();
        let link = crate::BigramRecord {
            prev_surface: "ご確認".into(),
            reading: "よろしく".into(),
            surface: "宜しく".into(),
            count: 1,
            last_used_unix: 0,
        };
        lexical
            .personal_mut()
            .apply_learned_word("よろしく", "宜しく", 1, 0);
        lexical.personal_mut().apply_learned_link(&link);
        assert!(snapshot.prefix_predictions("よろ", 1).is_empty());
        let top = |req: &PredictRequest| lexical.predict(req).candidates.remove(0).source;
        assert_eq!(top(&req), "personal_bigram");
        req.left_context.clear();
        assert_eq!(top(&req), "personal_history");
        req.private = true;
        assert_eq!(top(&req), "lexicon_prefix");
        req.private = false;
        lexical.personal_mut().clear_history();
        assert_eq!(top(&req), "lexicon_prefix");

        req.left_context = "ご確認".into();
        req.prefix_reading = "ヨロシク".into();
        {
            let mut personal = lexical.personal_mut();
            personal.apply_learned_word("よろしく", "宜しく", 1, 0);
            personal.apply_learned_link(&link);
            personal.add_user_entry("よろしく", "宜敷く");
            personal.add_user_entry("よろしく", "宜しく");
        }
        let result = lexical.predict(&req);
        assert_eq!(result.candidates[0].text, "宜敷く");
        assert_eq!(result.candidates[1].text, "宜しく");
        assert_eq!(result.candidates[1].source, "user_dictionary");
        req.private = true;
        assert!(lexical.predict(&req).candidates.iter().all(|item| {
            item.source != "user_dictionary" && !item.source.starts_with("personal_")
        }));
    }

    #[test]
    fn resident_engine_state_transitions_disabled_failed_and_reload() {
        let lexical = Arc::new(test_predictor());
        let lexicons = Arc::new(NeuralLexicons::empty());
        let tankanji = Arc::new(TankanjiIndex::default());
        let bad_assets = NeuralAssets::from_dir(std::path::Path::new("/nonexistent/v2-model"));
        let mut resident = ResidentEngine::new_dormant(
            bad_assets.clone(),
            Arc::clone(&lexicons),
            Arc::clone(&tankanji),
            Arc::clone(&lexical),
            EngineConfig::default(),
        );
        assert_eq!(resident.state(), ResidentState::Dormant);
        let mut attempts = 0usize;
        assert!(resident
            .get_with(|_| {
                attempts += 1;
                Err("missing explorer.k3".into())
            })
            .is_err());
        assert_eq!(resident.state(), ResidentState::Failed);
        assert_eq!(attempts, 1);

        // Second call while Failed must fail closed without retrying disk I/O.
        assert!(resident
            .get_with(|_| {
                attempts += 1;
                Err("should never retry while Failed".into())
            })
            .is_err());
        assert_eq!(resident.state(), ResidentState::Failed);
        assert_eq!(attempts, 1, "Failed state must not retry on every keystroke");

        // Live disable -> Disabled -> re-enable -> Dormant.
        resident.set_disabled(true);
        assert!(resident.is_disabled());
        assert!(resident.get().is_err());
        resident.set_disabled(false);
        assert_eq!(resident.state(), ResidentState::Dormant);

        // Reload assets resets cleanly while keeping shared Arc<LexicalPredictor>.
        resident.reload_assets(bad_assets.clone());
        assert_eq!(resident.state(), ResidentState::Dormant);
        assert!(Arc::ptr_eq(resident.lexical(), &lexical));

        // Disabled initialized with assets transitions Disabled -> Dormant on live enable.
        let mut initially_disabled = ResidentEngine::new_disabled(
            Some(bad_assets),
            Some(Arc::clone(&lexicons)),
            Arc::clone(&tankanji),
            Arc::clone(&lexical),
            EngineConfig::default(),
        );
        assert_eq!(initially_disabled.state(), ResidentState::Disabled);
        assert!(initially_disabled.get().is_err());
        initially_disabled.set_disabled(false);
        assert_eq!(initially_disabled.state(), ResidentState::Dormant);
    }

    #[test]
    fn effective_mixed_left_context_isolates_external_context_when_private() {
        assert_eq!(
            effective_mixed_left_context(true, "ラーメンを食べるための"),
            ""
        );
        assert_eq!(
            effective_mixed_left_context(false, "ラーメンを食べるための"),
            "ラーメンを食べるための"
        );
    }

    #[test]
    fn is_incomplete_prefix_guards_short_words_exact_words_and_unrelated_phrases() {
        use crate::lexicon::{LatticeEdge, LexiconEntry, PrefixEntry};
        struct PrefixLex;
        impl LexiconProvider for PrefixLex {
            fn exact_lookup(&self, reading: &str, _limit: usize) -> Vec<LexiconEntry> {
                match reading {
                    "して" | "ます" | "でも" | "かって" | "こうせい" => vec![LexiconEntry {
                        surface: reading.into(),
                        cost: 3000,
                        pos_cat: 1,
                        flags: 0,
                    }],
                    _ => Vec::new(),
                }
            }
            fn prefix_lookup(&self, prefix: &str, _limit: usize) -> Vec<PrefixEntry> {
                match prefix {
                    "しんかんせ" => vec![PrefixEntry {
                        reading: "しんかんせん".into(),
                        surface: "新幹線".into(),
                        cost: 2800,
                        pos_cat: 1,
                    }],
                    "としょか" => vec![PrefixEntry {
                        reading: "としょかん".into(),
                        surface: "図書館".into(),
                        cost: 2800,
                        pos_cat: 1,
                    }],
                    "きょうは" => vec![PrefixEntry {
                        reading: "きょうはく".into(),
                        surface: "脅迫".into(),
                        cost: 4200,
                        pos_cat: 1,
                    }],
                    "して" => vec![PrefixEntry {
                        reading: "してぃー".into(),
                        surface: "シティー".into(),
                        cost: 3200,
                        pos_cat: 1,
                    }],
                    "かって" => vec![PrefixEntry {
                        reading: "かってぃんぐ".into(),
                        surface: "カッティング".into(),
                        cost: 3500,
                        pos_cat: 1,
                    }],
                    _ => Vec::new(),
                }
            }
            fn lattice_edges(&self, _reading: &str) -> Vec<LatticeEdge> {
                Vec::new()
            }
        }
        let mut kanji = b"KRUKLX01".to_vec();
        kanji.resize(24, 0);
        let pred = LexicalPredictor::new(
            KanjiReadingsTable::from_bytes(kanji).unwrap(),
            PrefixLex,
            None,
        );
        // Incomplete mid-word prefixes -> true
        assert!(pred.is_incomplete_prefix("しんかんせ", Some("しんかんせ")));
        assert!(pred.is_incomplete_prefix("としょか", Some("図書カ")));
        // Complete/short words and unrelated multi-morpheme phrases -> false
        assert!(!pred.is_incomplete_prefix("して", Some("して")));
        assert!(!pred.is_incomplete_prefix("かって", Some("かって")));
        assert!(!pred.is_incomplete_prefix("きょうは", Some("今日は")));
    }

    fn build_synthetic_klex(entries: &[(char, &[&str])]) -> crate::lexicon::KanjiReadingsTable {
        let mut rows: Vec<(u32, u32, u32)> = Vec::with_capacity(entries.len());
        let mut pool: Vec<u8> = Vec::new();
        let mut sorted: Vec<(char, &[&str])> = entries.to_vec();
        sorted.sort_by_key(|&(ch, _)| ch as u32);
        for (ch, rds) in sorted {
            let blob = rds.join("\0");
            let off = pool.len() as u32;
            let len = blob.len() as u32;
            pool.extend_from_slice(blob.as_bytes());
            rows.push((ch as u32, off, len));
        }
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"KRUKLX01");
        bytes.extend_from_slice(&(rows.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        bytes.extend_from_slice(&(pool.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&0u32.to_le_bytes());
        for (cp, off, len) in rows {
            bytes.extend_from_slice(&cp.to_le_bytes());
            bytes.extend_from_slice(&off.to_le_bytes());
            bytes.extend_from_slice(&len.to_le_bytes());
        }
        bytes.extend_from_slice(&pool);
        crate::lexicon::KanjiReadingsTable::from_bytes(bytes).expect("valid synthetic klex")
    }

    #[test]
    fn rank_tankanji_candidates_prioritizes_official_joyo_tier_0_over_crowded_non_joyo() {
        // Populate 70 crowded non-Joyo / secondary kanji on `い` plus official Joyo `囲` & `胃`,
        // secondary Joyo `水` (non-official reading `い`), non-kanji `ゐ`, and rare OOV kanji `驫`.
        // Also populate `しつ` with OOV Joyo `𠮟` (CJK Ext B) and non-Joyo `驫`.
        let mut entries: Vec<(char, &[&str])> = Vec::new();
        let crowded_non_joyo: Vec<char> = ('\u{4E02}'..='\u{4E48}').collect(); // 71 chars
        assert!(crowded_non_joyo.len() >= 70);
        for &ch in &crowded_non_joyo {
            entries.push((ch, &["い"]));
        }
        entries.push(('囲', &["い"]));
        entries.push(('胃', &["い"]));
        entries.push(('水', &["すい", "い"]));
        entries.push(('ゐ', &["い"]));
        entries.push(('驫', &["い", "しつ"]));
        entries.push(('髙', &["たか"]));
        entries.push(('高', &["たか"]));
        entries.push(('𠮟', &["しつ"]));

        let table = build_synthetic_klex(&entries);
        let idx = TankanjiIndex::from_kanji_table(&table);

        // Give crowded non-Joyo & secondary `水` better raw freq_key (10) than `囲` (5000),
        // and mark `𠮟` and `驫` as OOV (`is_rare = 1`).
        let (prim_i, sec_i) = super::rank_tankanji_candidates(&idx, "い", |ch| match ch {
            '囲' => (0, 5000),
            '胃' => (0, 4000),
            'ゐ' => (0, 5),
            '驫' => (1, 999_999),
            _ => (0, 10),
        });
        let ranked_i: Vec<char> = prim_i.iter().chain(sec_i.iter()).copied().collect();
        let pos = |target: char| {
            ranked_i
                .iter()
                .position(|&c| c == target)
                .unwrap_or_else(|| panic!("missing `{target}` in {ranked_i:?}"))
        };
        // Tier 0 (official Joyo readings `胃`, `囲`) strictly beat Tier 1 (crowded non-Joyo & secondary `水`)
        assert!(pos('胃') < pos('囲'));
        assert!(pos('囲') < 64, "`囲` must surface inside Top-64, got pos {}", pos('囲'));
        assert!(pos('囲') < pos('水'), "official Joyo `囲` must beat secondary Joyo `水`");
        assert!(pos('水') < pos('ゐ'), "Tier 1 in-vocab kanji must beat Tier 2 non-kanji `ゐ`");
        assert!(prim_i.contains(&'ゐ'), "in-vocab non-kanji `ゐ` stays in primary");
        assert!(sec_i.contains(&'驫'), "OOV non-Joyo `驫` routed to secondary");
        assert!(pos('ゐ') < pos('驫'), "Tier 2 non-kanji must beat secondary OOV kanji `驫`");

        // OOV official Joyo `𠮟` (CJK Ext B) stays in Tier 0 primary ahead of non-Joyo `驫`
        let (prim_shitsu, sec_shitsu) =
            super::rank_tankanji_candidates(&idx, "しつ", |ch| match ch {
                '𠮟' => (1, 999_999),
                '驫' => (0, 10),
                _ => (0, 100),
            });
        let ranked_shitsu: Vec<char> = prim_shitsu
            .iter()
            .chain(sec_shitsu.iter())
            .copied()
            .collect();
        let pos_shitsu = |target: char| {
            ranked_shitsu
                .iter()
                .position(|&c| c == target)
                .unwrap_or_else(|| panic!("missing `{target}` in {ranked_shitsu:?}"))
        };
        assert!(prim_shitsu.contains(&'𠮟'));
        assert!(
            pos_shitsu('𠮟') < pos_shitsu('驫'),
            "OOV official Joyo `𠮟` must rank in Tier 0 ahead of non-Joyo `驫`"
        );

        // Non-Joyo Itaiji `髙` remains in Tier 1 primary directly after official Joyo `高`
        let (prim_taka, _) = super::rank_tankanji_candidates(&idx, "たか", |_| (0, 100));
        let pos_taka = |target: char| {
            prim_taka
                .iter()
                .position(|&c| c == target)
                .unwrap_or_else(|| panic!("missing `{target}` in {prim_taka:?}"))
        };
        assert!(pos_taka('高') < pos_taka('髙'));
    }

    #[test]
    fn has_unknown_katakana_run_distinguishes_attested_loanwords_from_garbled_fragments() {
        use crate::lexicon::{LatticeEdge, LexiconEntry, PrefixEntry};
        struct KataLex;
        impl LexiconProvider for KataLex {
            fn exact_lookup(&self, reading: &str, _limit: usize) -> Vec<LexiconEntry> {
                match reading {
                    "たいや" => vec![LexiconEntry {
                        surface: "タイヤ".into(),
                        cost: 3200,
                        pos_cat: 1,
                        flags: 0,
                    }],
                    "ぶれーき" => vec![LexiconEntry {
                        surface: "ブレーキ".into(),
                        cost: 3400,
                        pos_cat: 1,
                        flags: 0,
                    }],
                    _ => Vec::new(),
                }
            }
            fn prefix_lookup(&self, _prefix: &str, _limit: usize) -> Vec<PrefixEntry> {
                Vec::new()
            }
            fn lattice_edges(&self, _reading: &str) -> Vec<LatticeEdge> {
                Vec::new()
            }
        }
        assert!(!has_unknown_katakana_run(
            &KataLex,
            "タイヤの空気圧とブレーキの効きを見る"
        ));
        assert!(has_unknown_katakana_run(&KataLex, "キプを亡くした"));
        assert!(has_unknown_katakana_run(&KataLex, "今日のヨテウ"));
        assert!(!has_unknown_katakana_run(&KataLex, "普通に寝落ちしてただけだった"));
        // Prolonged sound mark (`ー`) in pure hiragana (`すごーい`) must not trigger, while an
        // unattested extended katakana fragment (`タイヤー`) must trigger.
        assert!(!has_unknown_katakana_run(&KataLex, "すごーい"));
        assert!(has_unknown_katakana_run(&KataLex, "タイヤー"));
    }

    #[test]
    fn resident_engine_set_cpu_threads_persists_across_states() {
        let lexical = Arc::new(test_predictor());
        let lexicons = Arc::new(NeuralLexicons::empty());
        let tankanji = Arc::new(TankanjiIndex::default());
        let assets = NeuralAssets::from_dir(std::path::Path::new("/nonexistent/v2-model"));
        let mut resident = ResidentEngine::new_dormant(
            assets,
            lexicons,
            tankanji,
            lexical,
            EngineConfig::default(),
        );
        assert_eq!(resident.config().cpu_threads, 0);
        resident.set_cpu_threads(4);
        assert_eq!(resident.config().cpu_threads, 4);
        resident.set_disabled(true);
        assert_eq!(resident.config().cpu_threads, 4);
        resident.set_cpu_threads(1);
        assert_eq!(resident.config().cpu_threads, 1);
        resident.set_disabled(false);
        assert_eq!(resident.config().cpu_threads, 1);
    }
}
