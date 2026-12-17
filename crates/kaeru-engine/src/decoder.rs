//! Unified Kaeru v2 Conversion & Prediction Engine supporting all 3 experimental strategies
//! (`ReadingCursorBeam`, `NeuralLattice`, `HybridAlignBeam`) + `RawGreedy` baseline.
use crate::candidate_fsm::{is_noisy_lexicon_surface, CandidateEvent, CandidateMenuFsm};
use crate::candidate_pool::{CandidateLayer, CandidatePool, RepairEvidence};
use crate::conversion_fsm::{ConversionPipelineFsm, ConversionTrace, ReadingSearch};
use crate::english::EnglishAssist;
use crate::graph::KnowledgeGraph;
use crate::lattice::LatticeBuilder;
use crate::lexicon::{KanjiReadingsTable, LexiconProvider};
use crate::llama_ffi::{greedy_token, top_k_log_probs, InferenceLimits, LlamaRuntime, ModelSource};
use crate::personal::PersonalIndex;
use crate::reading_cursor::{CursorState, ReadingAligner};
use crate::tankanji::TankanjiIndex;
use crate::typo::{expand_typo_variants, normalize_hiragana, to_katakana, EditKind};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DecoderMode {
    /// Unconstrained raw greedy generation (baseline to measure LLM hallucination rate).
    RawGreedy,
    /// Strategy B: Reading-Cursor Synchronized Speculative Beam Decoding + Lattice complement.
    #[default]
    ReadingCursorBeam,
    /// Strategy A: Pure-Rust Apache-2.0 SudachiDict+Typo Lattice N-best + Causal LM scoring.
    NeuralLattice,
    /// Strategy H: Fast Beam Generation + Typo-Tolerant Reading Aligner + Lattice fallback.
    HybridAlignBeam,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PromptFormat {
    /// `zenz-v3.2` PUA format: `\u{ee02}{left}\u{ee00}{KATAKANA}\u{ee01}`
    #[default]
    ZenzV3,
    /// Kaeru-Core native 1-model format (`llm-jp-3` Unigram): `{left}\n読:{hira}\n→`
    KaeruCoreV1,
    /// Kaeru-Core v3 Asymmetric format: Character-Atomic Reading Prefill × Subword Kanji Decode!
    KaeruCoreV2,
    /// Kaeru-Core v7 Bilingual + Micro-GraphRAG format:
    /// `[left]\n[辞: GraphRAG hints]\n読:{char-atomic reading}\n→` (plus English `英:` support!)
    KaeruCoreV3,
    /// General-purpose Japanese Causal LM (zero-shot likelihood `P(surface | left)` for Strategy A,
    /// or few-shot/instruction format for generation).
    PlainJapaneseLm,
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
    pub hallucination_blocked: usize,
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

#[derive(Clone, Debug)]
pub struct EngineConfig {
    pub mode: DecoderMode,
    pub prompt_format: PromptFormat,
    pub beam_width: usize,
    pub top_k_per_step: usize,
    pub lattice_nbest: usize,
    pub max_typo_edits: u8,
    pub lattice_cost_weight: f32,
    /// Optional 2nd-stage Pro rescorer weight (`final = zenz_score + rescore_alpha * lm_score`).
    pub rescore_alpha: f32,
    /// Skip 2nd-stage rescorer when top1 - top2 beam margin already exceeds this threshold (nats).
    pub rescore_skip_margin: f32,
    /// Single-model self-rescore (`DELEGATE:DEEP_RETHINK`) weight for unified `KaeruCore` models
    /// when no external 2nd rescorer is loaded (+0 MiB extra RAM). Set > 0.0 to enable.
    pub self_rescore_alpha: f32,
    /// Dynamic beam pruning margin (nats): drop active beams more than this far behind best beam.
    pub beam_prune_margin: f32,
    /// Optional `zenz-v3.2` conversion profile/topic tag (`\u{ee03}{profile}`, e.g. `プログラミング`, `医療`).
    pub conversion_profile: String,
    /// Per-plugin ON/OFF flags for deterministic rewriters (date/weekday, calc, symbols, epoch, uuid, base).
    pub rewriters: crate::rewriters::RewriterConfig,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            mode: DecoderMode::ReadingCursorBeam,
            prompt_format: PromptFormat::ZenzV3,
            beam_width: 4,
            top_k_per_step: 32,
            lattice_nbest: 24,
            max_typo_edits: 0,
            lattice_cost_weight: 0.00018,
            rescore_alpha: 0.75,
            rescore_skip_margin: 3.5,
            self_rescore_alpha: 0.0,
            beam_prune_margin: 3.0,
            conversion_profile: String::new(),
            rewriters: crate::rewriters::RewriterConfig::default(),
        }
    }
}

pub struct ConversionEngine<L: LexiconProvider> {
    pub llama: LlamaRuntime,
    pub rescorer: Option<LlamaRuntime>,
    pub tankanji: TankanjiIndex,
    pub(crate) lexical: Arc<LexicalPredictor<L>>,
    pub config: EngineConfig,
}

pub enum ResidentEngine<L: LexiconProvider> {
    Loaded(Box<ConversionEngine<L>>),
    Dormant(Box<DormantEngine<L>>),
}

/// Dictionaries and settings survive idle periods. Models and KV allocations do not.
pub struct DormantEngine<L: LexiconProvider> {
    llama: ModelSource,
    rescorer: Option<ModelSource>,
    tankanji: TankanjiIndex,
    lexical: Arc<LexicalPredictor<L>>,
    config: EngineConfig,
}

impl<L: LexiconProvider> ResidentEngine<L> {
    pub fn unload(&mut self) {
        if let Self::Loaded(engine) = self {
            *self = Self::Dormant(Box::new(DormantEngine {
                llama: engine.llama.source(),
                rescorer: engine.rescorer.as_ref().map(LlamaRuntime::source),
                tankanji: std::mem::take(&mut engine.tankanji),
                lexical: engine.lexical.clone(),
                config: engine.config.clone(),
            }));
        }
    }

    pub fn config_mut(&mut self) -> &mut EngineConfig {
        match self {
            Self::Loaded(engine) => &mut engine.config,
            Self::Dormant(engine) => &mut engine.config,
        }
    }

    pub fn get(&mut self) -> Result<&mut ConversionEngine<L>, String> {
        if let Self::Dormant(engine) = self {
            // Preserve the dormant state for retry if either load fails.
            *self = Self::Loaded(Box::new(ConversionEngine {
                llama: engine.llama.load()?,
                rescorer: engine.rescorer.as_ref().map(ModelSource::load).transpose()?,
                tankanji: std::mem::take(&mut engine.tankanji),
                lexical: engine.lexical.clone(),
                config: engine.config.clone(),
            }));
        }
        let Self::Loaded(engine) = self else { unreachable!() };
        Ok(engine)
    }
}

/// Shared with the input thread. Only the model owner can access the runtime and KV cache.
pub struct LexicalPredictor<L: LexiconProvider> {
    pub kanji: KanjiReadingsTable,
    pub lexicon: L,
    pub graph: Option<KnowledgeGraph>,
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

// Only EOS completions have log probabilities. An active beam rescued at the
// reading boundary has a synthetic score and must never affect confidence.
fn record_beam_evidence(
    pool: &mut CandidatePool,
    finished: &[CandidateItem],
    log_probs: &[f32],
    reading_len: usize,
) {
    if log_probs.len() < 2 || reading_len == 0 {
        return;
    }
    let mut exact = std::collections::HashMap::<&str, f32>::new();
    for (item, &lp) in finished.iter().zip(log_probs) {
        if item.edit_kind != EditKind::Exact || !item.reading_verified {
            continue;
        }
        if !lp.is_finite() {
            return;
        }
        let best = exact.entry(&item.text).or_insert(lp);
        *best = best.max(lp);
    }
    if exact.len() < 2 {
        return;
    }
    let mut top = f32::NEG_INFINITY;
    let mut second = f32::NEG_INFINITY;
    for &lp in exact.values() {
        second = second.max(top.min(lp));
        top = top.max(lp);
    }
    let len = reading_len as f32;
    pool.set_confidence(((top - second) / len).min(1.0));
    for (text, lp) in exact {
        pool.support(text, ((lp - top) / len).max(-1.0), 0.0);
    }
}

#[test]
fn confidence_compares_distinct_exact_surfaces_before_alignment_penalties() {
    let beam = |text: &str, edit_kind| CandidateItem {
        text: text.into(),
        source: "cursor_beam".into(),
        score: -5.0,
        edit_kind,
        reading_verified: true,
    };
    let beams = [
        beam("橋", EditKind::Exact),
        beam("橋", EditKind::Exact),
        beam("箸", EditKind::CommonSlip),
        beam("端", EditKind::Exact),
    ];
    let confidence = |scores: &[f32]| {
        let mut pool = CandidatePool::new();
        record_beam_evidence(&mut pool, &beams, scores, 2);
        pool.confidence()
    };
    assert_eq!(confidence(&[-1.25, -1.0, -0.5, -2.0]), 0.5);
    assert_eq!(confidence(&[-1.25, -1.0, -0.5]), 0.0);
    assert_eq!(confidence(&[-1.25, -1.0, -0.5, f32::NAN]), 0.0);
}

impl<L: LexiconProvider> ConversionEngine<L> {
    pub fn new(
        llama: LlamaRuntime,
        kanji: KanjiReadingsTable,
        lexicon: L,
        personal: PersonalIndex,
        config: EngineConfig,
    ) -> Self {
        let tankanji = TankanjiIndex::from_kanji_table(&kanji);
        Self {
            llama,
            rescorer: None,
            tankanji,
            lexical: Arc::new(LexicalPredictor {
                kanji,
                lexicon,
                graph: None,
                english: None,
                personal: Mutex::new(Arc::new(personal)),
            }),
            config,
        }
    }

    /// Take a handle after attaching the optional graph and English lexicon.
    pub fn lexical_predictor(&self) -> Arc<LexicalPredictor<L>> {
        self.lexical.clone()
    }

    /// Bound all stages of one automatic request, even if a stage resets its own budget.
    pub fn with_inference_limits<T>(
        &mut self,
        deadline: Instant,
        cancel: Arc<AtomicBool>,
        gate: Option<crate::llama_ffi::GenerationGate>,
        run: impl FnOnce(&mut Self) -> T,
    ) -> T {
        struct Job<'a, L: LexiconProvider>(&'a mut ConversionEngine<L>);
        impl<L: LexiconProvider> Drop for Job<'_, L> {
            fn drop(&mut self) {
                self.0.llama.set_job(None);
                if let Some(model) = &mut self.0.rescorer {
                    model.set_job(None);
                }
            }
        }

        let limits = InferenceLimits { deadline, cancel };
        if let Some(model) = &mut self.rescorer {
            model.set_job(Some(limits.clone()));
        }
        self.llama.set_job(Some(limits));
        self.llama.generation_gate = gate.map(|mut gate| {
            gate.until = gate.until.min(deadline);
            gate
        });
        let job = Job(self);
        run(job.0)
    }

    /// Initializes a clean staged `CandidateMenuFsm` (`TopAi -> WithLexicon -> Exhaustive`)
    /// for a reading/segment with its initial AI candidates.
    pub fn open_candidate_fsm(
        &self,
        reading: &str,
        top_ai: Vec<CandidateItem>,
    ) -> CandidateMenuFsm {
        let mut fsm = CandidateMenuFsm::new();
        fsm.apply(
            CandidateEvent::Begin {
                reading: reading.to_string(),
                top_ai,
            },
            &self.lexical.lexicon,
            &self.tankanji,
        );
        fsm
    }

    /// Expands a reading through all FSM stages (`TopAi -> WithLexicon -> Exhaustive`) so EVERY
    /// matching symbol, dictionary homophone, single kanji (JIS1..4 / itaiji / kyujitai), and
    /// kana literal is returned in deterministic deduplicated order.
    pub fn expand_exhaustive_candidates(
        &self,
        reading: &str,
        top_ai: Vec<CandidateItem>,
    ) -> Vec<CandidateItem> {
        let mut fsm = self.open_candidate_fsm(reading, top_ai);
        fsm.apply(
            CandidateEvent::ExpandAll,
            &self.lexical.lexicon,
            &self.tankanji,
        );
        fsm.candidates().to_vec()
    }

    /// Attaches a zero-copy mmap `KnowledgeGraph` (`KRUGPH01`) for sub-millisecond
    /// Micro-GraphRAG hint injection (`PromptFormat::KaeruCoreV3`, `RssAnon = 0 MiB`).
    pub fn with_graph(mut self, graph: KnowledgeGraph) -> Self {
        Arc::get_mut(&mut self.lexical)
            .expect("attach graph before sharing the lexical predictor")
            .graph = Some(graph);
        self
    }

    pub fn with_english(mut self, english: EnglishAssist) -> Self {
        Arc::get_mut(&mut self.lexical)
            .expect("attach english before sharing the lexical predictor")
            .english = Some(english);
        self
    }

    pub fn with_rescorer(mut self, rescorer: LlamaRuntime) -> Self {
        self.rescorer = Some(rescorer);
        self
    }

    pub fn has_rescorer(&self) -> bool {
        self.rescorer.is_some()
    }

    /// Extracts a clean single-line left context tail for `ZenzV3` (`\u{ee02}...\u{ee00}`).
    ///
    /// - Drops any previous lines before the last `\n` / `\r` so a new line never inherits
    ///   unrelated text from an earlier paragraph (which caused `前の行\n` + `にかい` -> `に書い`).
    /// - Strips control characters (`\t`, NUL, U+FFFC) and trailing delimiter/arrow prefixes
    ///   (`- `, `・`, `→`, `->`, `ー＞`) that poison zenz's clause continuation.
    pub(crate) fn sanitize_zenz_left_context(left_context: &str, max_chars: usize) -> String {
        let raw_left = left_context.split(" ||| ").next().unwrap_or("");
        let last_line = raw_left
            .rsplit(['\n', '\r'])
            .next()
            .unwrap_or("");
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
        if trimmed.is_empty() {
            return String::new();
        }
        // Pure bullet / arrow / colon prompt delimiters carry no Japanese grammatical left context
        if matches!(
            trimmed,
            "-" | "*" | "•" | "・" | "→" | "->" | "=>" | "ー＞" | "＞" | ">" | ":" | "："
        ) || trimmed.ends_with("->")
            || trimmed.ends_with("=>")
            || trimmed.ends_with('→')
            || trimmed.ends_with("ー＞")
        {
            return String::new();
        }
        // Strip leading markdown bullet (`- `, `* `) on the current line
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

    /// Extracts a clean single-line right context head after the cursor for `ZenzV3` (`\u{ee07}...`).
    pub fn sanitize_zenz_right_context(context: &str, max_chars: usize) -> String {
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

    fn format_v2_pua_prompt(
        context: &str,
        input: &str,
        tag: Option<char>,
        convert_kana: bool,
        max_left_chars: usize,
        max_right_chars: usize,
    ) -> String {
        let mut left_tail = Self::sanitize_zenz_left_context(context, max_left_chars);
        let right_head = Self::sanitize_zenz_right_context(context, max_right_chars);
        if !convert_kana && !left_tail.is_empty() && !left_tail.ends_with(char::is_whitespace) {
            left_tail.push(' ');
        }
        let body: String = if convert_kana {
            to_katakana(input)
                .chars()
                .map(|c| {
                    let o = c as u32;
                    if (0xFF10..=0xFF19).contains(&o) {
                        char::from_u32(o - 0xFEE0).unwrap_or(c)
                    } else {
                        c
                    }
                })
                .collect()
        } else {
            input.to_string()
        };
        let mut p = String::new();
        if let Some(t) = tag {
            p.push(t);
        }
        if !left_tail.is_empty() {
            p.push('\u{ee02}');
            p.push_str(&left_tail);
        }
        if !right_head.is_empty() {
            p.push('\u{ee07}');
            p.push_str(&right_head);
        }
        p.push('\u{ee00}');
        p.push_str(&body);
        p.push('\u{ee01}');
        p
    }

    fn is_en_confusable_input(text: &str) -> bool {
        const CONFUSABLES: &[&str] = &[
            "their", "there", "they're", "affect", "effect", "its", "it's", "your", "you're",
            "then", "than", "lose", "loose", "principal", "principle", "complement", "compliment",
            "accept", "except", "weather", "whether", "passed", "past", "peace", "piece",
            "discrete", "discreet", "ensure", "insure", "cite", "site", "sight", "bare", "bear",
            "break", "brake", "desert", "dessert", "stationary", "stationery", "role", "roll",
            "waist", "waste", "council", "counsel", "led", "lead", "allowed", "aloud",
            "capital", "capitol", "breath", "breathe", "advice", "advise", "device", "devise",
            "farther", "further", "to", "too", "two", "here", "hear", "write", "right",
            "know", "no", "knew", "new", "where", "wear", "were", "we're", "whose", "who's",
        ];
        text.split_whitespace().any(|w| {
            let clean = w
                .trim_matches(|c: char| !c.is_ascii_alphabetic() && c != '\'')
                .to_ascii_lowercase();
            CONFUSABLES.contains(&clean.as_str())
        })
    }

    fn format_zenz_v3_prompt(
        context: &str,
        reading_hira: &str,
        profile: &str,
        max_left_chars: usize,
        max_right_chars: usize,
    ) -> String {
        let left_tail = Self::sanitize_zenz_left_context(context, max_left_chars);
        let right_head = Self::sanitize_zenz_right_context(context, max_right_chars);
        // Convert fullwidth digits `０-９` -> `0-9` inside the prompt so zenz handles
        // mixed numeric dates/times (`８がつ１にち` -> `8月1日`, `３じ` -> `3時`) cleanly.
        let kata: String = to_katakana(reading_hira)
            .chars()
            .map(|c| {
                let o = c as u32;
                if (0xFF10..=0xFF19).contains(&o) {
                    char::from_u32(o - 0xFEE0).unwrap_or(c)
                } else {
                    c
                }
            })
            .collect();
        let mut p = String::new();
        let trimmed_profile = profile.trim();
        if !trimmed_profile.is_empty() {
            p.push('\u{ee03}');
            p.push_str(trimmed_profile);
        }
        if !left_tail.is_empty() {
            p.push('\u{ee02}');
            p.push_str(&left_tail);
        }
        if !right_head.is_empty() {
            p.push('\u{ee07}');
            p.push_str(&right_head);
        }
        p.push('\u{ee00}');
        p.push_str(&kata);
        p.push('\u{ee01}');
        p
    }

    pub fn format_prompt(&self, left_context: &str, reading_hira: &str) -> String {
        let raw_left = left_context.split(" ||| ").next().unwrap_or("");
        let left_tail: String = if self.config.prompt_format == PromptFormat::ZenzV3 {
            Self::sanitize_zenz_left_context(left_context, 64)
        } else {
            raw_left
                .chars()
                .rev()
                .take(64)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect()
        };
        match self.config.prompt_format {
            PromptFormat::ZenzV3 => Self::format_zenz_v3_prompt(
                left_context,
                reading_hira,
                &self.config.conversion_profile,
                64,
                32,
            ),
            PromptFormat::KaeruCoreV1 | PromptFormat::KaeruCoreV2 => {
                if left_tail.is_empty() {
                    format!("読:{reading_hira}\n→")
                } else {
                    format!("{left_tail}\n読:{reading_hira}\n→")
                }
            }
            PromptFormat::KaeruCoreV3 => {
                // Micro-GraphRAG (<0.3ms, RssAnon 0 MiB): inject top-5 contextually voted entities
                // into the `辞:` hint line when KnowledgeGraph is loaded and finds clean support.
                let hint_line = if let Some(ref g) = self.lexical.graph {
                    let hints = g.retrieve_hints_with_lexicon(
                        &left_tail,
                        reading_hira,
                        &self.lexical.lexicon,
                        5,
                    );
                    if hints.is_empty() {
                        String::new()
                    } else {
                        let joined = hints
                            .into_iter()
                            .map(|h| h.surface)
                            .collect::<Vec<_>>()
                            .join(",");
                        format!("辞:{joined}")
                    }
                } else {
                    String::new()
                };
                match (left_tail.is_empty(), hint_line.is_empty()) {
                    (true, true) => format!("読:{reading_hira}\n→"),
                    (false, true) => format!("{left_tail}\n読:{reading_hira}\n→"),
                    (true, false) => format!("{hint_line}\n読:{reading_hira}\n→"),
                    (false, false) => format!("{left_tail}\n{hint_line}\n読:{reading_hira}\n→"),
                }
            }
            PromptFormat::PlainJapaneseLm => {
                // Direct Japanese context continuation prompt for zero-shot LM likelihood scoring
                if left_tail.is_empty() {
                    "日本語の自然な文章：".to_string()
                } else {
                    left_tail
                }
            }
        }
    }

    /// Tokenizes prompt cleanly, matching HF SentencePiece Unigram exact `<0x0A>` newline and
    /// leading `▁` space semantics for `KaeruCoreV1` and character-atomic reading prefill for `KaeruCoreV2/V3`.
    fn tokenize_prompt(&self, prompt: &str) -> Result<Vec<i32>, String> {
        if !matches!(
            self.config.prompt_format,
            PromptFormat::KaeruCoreV1 | PromptFormat::KaeruCoreV2 | PromptFormat::KaeruCoreV3
        ) {
            return self.llama.tokenize_prompt_str(prompt);
        }
        let nl_tok = self
            .llama
            .tokenize("<0x0A>", false, true)
            .ok()
            .and_then(|v| if v.len() == 1 { Some(v[0]) } else { None })
            .unwrap_or(18);
        // Anchor bare pieces after `:` so SentencePiece UGM (`t5`) NEVER injects a bogus leading `▁`
        // (add_space_prefix) onto every single character of `読:...` or onto `→` / `読:` after `<0x0A>`!
        let colon_pfx = self.llama.tokenize(":", false, false)?;
        let tokenize_bare = |s: &str| -> Result<Vec<i32>, String> {
            let mut buf = String::with_capacity(s.len() + 1);
            buf.push(':');
            buf.push_str(s);
            let full = self.llama.tokenize(&buf, false, false)?;
            if !colon_pfx.is_empty() && full.starts_with(&colon_pfx) && full.len() > colon_pfx.len()
            {
                Ok(full[colon_pfx.len()..].to_vec())
            } else {
                self.llama.tokenize(s, false, false)
            }
        };
        let char_atomic_reading = matches!(
            self.config.prompt_format,
            PromptFormat::KaeruCoreV2 | PromptFormat::KaeruCoreV3
        );
        let mut ids: Vec<i32> = Vec::new();
        for (i, line) in prompt.split('\n').enumerate() {
            if i == 0 {
                if char_atomic_reading && line.starts_with("読:") {
                    // `[BOS, ▁読, :]` + 1 bare token per reading character!
                    ids.extend(self.llama.tokenize(" 読:", true, false)?);
                    for ch in line["読:".len()..].chars() {
                        let mut buf = [0u8; 4];
                        let s = ch.encode_utf8(&mut buf);
                        ids.extend(tokenize_bare(s)?);
                    }
                } else {
                    let with_sp = format!(" {line}");
                    ids.extend(self.llama.tokenize(&with_sp, true, false)?);
                }
            } else {
                ids.push(nl_tok);
                if char_atomic_reading && line.starts_with("読:") {
                    ids.extend(tokenize_bare("読:")?);
                    for ch in line["読:".len()..].chars() {
                        let mut buf = [0u8; 4];
                        let s = ch.encode_utf8(&mut buf);
                        ids.extend(tokenize_bare(s)?);
                    }
                } else if !line.is_empty() {
                    ids.extend(tokenize_bare(line)?);
                }
            }
        }
        Ok(ids)
    }

    /// Runs a single fast greedy pass with the native Kaeru English prompt tag:
    /// - Kaeru v2 (`has_v2_pua_tags`): `\u{ee0a}` (predict) or `\u{ee0b}` (spell/homophone)
    /// - Kaeru v1 (`!has_v2_pua_tags`): `<BOTAG>en` (`\u{ee03}en`)
    fn run_kaeru_en_greedy(
        &mut self,
        left_context: &str,
        input: &str,
        is_predict: bool,
        max_tokens: usize,
        budget_ms: u32,
    ) -> Result<String, String> {
        let prompt = if self.llama.has_v2_pua_tags() {
            let tag = if is_predict { '\u{ee0a}' } else { '\u{ee0b}' };
            Self::format_v2_pua_prompt(left_context, input, Some(tag), false, 64, 32)
        } else {
            Self::format_zenz_v3_prompt(left_context, input, "en", 64, 32)
        };
        self.llama
            .set_deadline(Duration::from_millis(budget_ms.max(20) as u64));
        let res = (|| -> Result<String, String> {
            let prefix = self.tokenize_prompt(&prompt)?;
            let mut idx = self.llama.eval_prefix_cached(&prefix)?;
            let mut out = String::new();
            for pos in (prefix.len() as i32..).take(max_tokens.clamp(1, 48)) {
                if self.llama.is_aborted() {
                    break;
                }
                let Some(tok) = greedy_token(self.llama.logits_slice(idx)?) else {
                    break;
                };
                if self.llama.is_stop_token(tok) {
                    break;
                }
                let piece = self.llama.token_piece(tok);
                if piece.contains('\n') {
                    break;
                }
                out.push_str(piece);
                idx = self.llama.decode_step_multi(&[(0, tok, pos)])?[0];
            }
            Ok(out.trim().to_string())
        })();
        self.llama.clear_deadline();
        res
    }

    /// Explicit English contextual word/phrase prediction (`\u{ee0a}` on Kaeru v2).
    pub fn assist_english_predict(
        &mut self,
        left_context: &str,
        prefix: &str,
        max_tokens: usize,
        budget_ms: u32,
    ) -> Result<String, String> {
        let trimmed = prefix.trim();
        let is_kaeru = self.llama.is_kaeru_v2() || self.llama.has_v2_pua_tags();
        if self.config.mode == DecoderMode::RawGreedy && is_kaeru {
            return self.run_kaeru_en_greedy(left_context, trimmed, true, max_tokens, budget_ms);
        }
        // Multi-word phrase prediction (`max_tokens > 8`) on v2 uses neural `\u{ee0a}` directly
        if self.llama.has_v2_pua_tags() && max_tokens > 8 {
            if let Ok(nn_raw) = self.run_kaeru_en_greedy(left_context, trimmed, true, max_tokens, budget_ms) {
                let cleaned = nn_raw
                    .trim()
                    .trim_end_matches(['.', ',', '!', '?', ';', ':'])
                    .trim();
                if !cleaned.is_empty() {
                    return Ok(cleaned.to_string());
                }
            }
        }
        self.assist_english_inner(left_context, trimmed, true, max_tokens, budget_ms)
    }

    /// Bilingual English spell-correction & contextual prefix completion.
    ///
    /// Uses Hybrid Neural (`\u{ee0a}`/`\u{ee0b}` on Kaeru v2, `\u{ee03}en` on v1) × Pure-Rust `EnglishAssist`:
    /// - In `DecoderMode::RawGreedy`, bypasses `EnglishAssist` so benchmarks measure raw neural accuracy.
    /// - Prefix completion fuses full-sentence neural context with `EnglishAssist` collocation bigrams.
    /// - Spell correction runs `<0.2ms` `EnglishAssist` first and invokes neural rescue for OOV typos
    ///   and (on v2) contextual homophone/confusable disambiguation (`their/there/they're`, `affect/effect`, etc.).
    pub fn assist_english(
        &mut self,
        left_context: &str,
        input: &str,
        max_tokens: usize,
        budget_ms: u32,
    ) -> Result<String, String> {
        let trimmed = input.trim();
        let is_predict = !trimmed.contains(' ') && max_tokens <= 8;
        self.assist_english_inner(left_context, trimmed, is_predict, max_tokens, budget_ms)
    }

    fn assist_english_inner(
        &mut self,
        left_context: &str,
        trimmed: &str,
        is_predict: bool,
        max_tokens: usize,
        budget_ms: u32,
    ) -> Result<String, String> {
        let is_kaeru_v2 = self.llama.is_kaeru_v2() || self.llama.has_v2_pua_tags();

        // Pure neural evaluation in `RawGreedy` mode (zero dictionary / EnglishAssist post-processing)
        if self.config.mode == DecoderMode::RawGreedy && is_kaeru_v2 {
            return self.run_kaeru_en_greedy(left_context, trimmed, is_predict, max_tokens, budget_ms);
        }

        if self.lexical.english.is_some() {
            // 1. Contextual single-word prefix completion (`en_predict`)
            if is_predict {
                if self.llama.has_v2_pua_tags() && !trimmed.is_empty() {
                    if let Ok(nn_raw) =
                        self.run_kaeru_en_greedy(left_context, trimmed, true, max_tokens.max(8), budget_ms)
                    {
                        let nn_first = nn_raw
                            .split_whitespace()
                            .next()
                            .unwrap_or("")
                            .trim_matches(|c: char| !c.is_ascii_alphabetic() && c != '\'' && c != '-');
                        let low_pfx = trimmed.to_ascii_lowercase();
                        let low_nn = nn_first.to_ascii_lowercase();
                        if !low_nn.is_empty()
                            && low_nn.starts_with(&low_pfx)
                            && low_nn.len() > low_pfx.len()
                        {
                            let formatted = if trimmed.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                                let mut chs = low_nn.chars();
                                match chs.next() {
                                    Some(f) => format!("{}{}", f.to_ascii_uppercase(), chs.as_str()),
                                    None => low_nn,
                                }
                            } else {
                                low_nn
                            };
                            return Ok(formatted);
                        }
                    }
                }
                let scored = self.lexical.english.as_ref().unwrap().predict_words_scored(
                    left_context,
                    trimmed,
                    12,
                );
                if is_kaeru_v2 && !self.llama.has_v2_pua_tags() && !trimmed.is_empty() {
                    if let Ok(nn_raw) = self.run_kaeru_en_greedy(left_context, trimmed, true, max_tokens.max(8), budget_ms) {
                        let nn_first = nn_raw
                            .split_whitespace()
                            .next()
                            .unwrap_or("")
                            .trim_matches(|c: char| !c.is_ascii_alphabetic());
                        let low_pfx = trimmed.to_ascii_lowercase();
                        let low_nn = nn_first.to_ascii_lowercase();
                        let eng = self.lexical.english.as_ref().unwrap();
                        if !low_nn.is_empty()
                            && low_nn.starts_with(&low_pfx)
                            && low_nn.len() > low_pfx.len()
                            && eng.contains_exact(&low_nn)
                        {
                            let nn_bg_score = scored
                                .iter()
                                .find(|(w, _, bg)| *bg && w.eq_ignore_ascii_case(&low_nn))
                                .map(|(_, sc, _)| *sc);
                            let top_bg_score = scored
                                .first()
                                .filter(|(_, _, bg)| *bg)
                                .map(|(_, sc, _)| *sc);
                            let allow_neural = match (top_bg_score, nn_bg_score) {
                                (None, _) => true,
                                (Some(t_sc), Some(n_sc)) => (t_sc - n_sc) <= 5.5,
                                (Some(_), None) => false,
                            };
                            if allow_neural {
                                let formatted = if trimmed.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                                    let mut chs = low_nn.chars();
                                    match chs.next() {
                                        Some(f) => format!("{}{}", f.to_ascii_uppercase(), chs.as_str()),
                                        None => low_nn,
                                    }
                                } else {
                                    low_nn
                                };
                                return Ok(formatted);
                            }
                        }
                    }
                }
                if let Some((pred, _, _)) = scored.into_iter().next() {
                    return Ok(pred);
                }
            }

            // 2. Spell correction (`en_spell`):
            //    For Kaeru v2 (`\u{ee0b}`), consult neural model FIRST so valid OOV technical/rare words
            //    (`en_clean_guard`) are never corrupted by SymSpell and contextual homophones/typos use
            //    full sentence context; fall back to `EnglishAssist` only on unambiguous human typos or OOV errors.
            if self.llama.has_v2_pua_tags() {
                let cap = max_tokens.max(trimmed.len() + 8).min(48);
                if let Ok(nn_out) = self.run_kaeru_en_greedy(left_context, trimmed, false, cap, budget_ms) {
                    let eng = self.lexical.english.as_ref().unwrap();
                    let same_words =
                        nn_out.split_whitespace().count() == trimmed.split_whitespace().count();
                    if !nn_out.is_empty() && same_words {
                        if nn_out.eq_ignore_ascii_case(trimmed) {
                            let mut prev_w: Option<String> = left_context
                                .split(|c: char| !c.is_ascii_alphabetic())
                                .rev()
                                .find(|w| !w.is_empty())
                                .map(|w| w.to_ascii_lowercase());
                            let mut has_clear_typo = false;
                            for w in trimmed.split_whitespace() {
                                let clean = w.trim_matches(|c: char| !c.is_ascii_alphabetic());
                                if !clean.is_empty() {
                                    if eng.has_dist1_common_typo(prev_w.as_deref(), clean) {
                                        has_clear_typo = true;
                                        break;
                                    }
                                    prev_w = Some(clean.to_ascii_lowercase());
                                }
                            }
                            if !has_clear_typo {
                                return Ok(nn_out);
                            }
                        } else if !eng.has_unknown_alpha_word(&nn_out) {
                            return Ok(nn_out);
                        }
                    }
                }
            }

            let (eng_fixed, has_oov) = {
                let eng = self.lexical.english.as_ref().unwrap();
                let fixed = eng.correct_text(left_context, trimmed);
                let oov = eng.has_unknown_alpha_word(&fixed);
                (fixed, oov)
            };
            let needs_ctx_homophone = self.llama.has_v2_pua_tags()
                && !left_context.trim().is_empty()
                && Self::is_en_confusable_input(trimmed);
            if is_kaeru_v2 && (has_oov || needs_ctx_homophone) {
                let cap = max_tokens.max(trimmed.len() + 8).min(48);
                if let Ok(nn_out) = self.run_kaeru_en_greedy(left_context, trimmed, false, cap, budget_ms) {
                    let eng = self.lexical.english.as_ref().unwrap();
                    let same_words =
                        nn_out.split_whitespace().count() == trimmed.split_whitespace().count();
                    if !nn_out.is_empty() && same_words && !eng.has_unknown_alpha_word(&nn_out) {
                        return Ok(nn_out);
                    }
                }
            }
            return Ok(eng_fixed);
        }

        if is_kaeru_v2 {
            return self.run_kaeru_en_greedy(left_context, trimmed, is_predict, max_tokens, budget_ms);
        }

        let left_tail: String = left_context
            .chars()
            .rev()
            .take(96)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let prompt = if left_tail.is_empty() {
            format!("英:{trimmed}\n→")
        } else {
            format!("{left_tail}\n英:{trimmed}\n→")
        };
        self.llama
            .set_deadline(Duration::from_millis(budget_ms.max(20) as u64));
        let res = (|| -> Result<String, String> {
            let prefix = self.tokenize_prompt(&prompt)?;
            let mut idx = self.llama.eval_prefix_cached(&prefix)?;
            let mut out = String::new();
            for pos in (prefix.len() as i32..).take(max_tokens.clamp(1, 48)) {
                if self.llama.is_aborted() {
                    break;
                }
                let Some(tok) = greedy_token(self.llama.logits_slice(idx)?) else {
                    break;
                };
                if self.llama.is_stop_token(tok) {
                    break;
                }
                let piece = self.llama.token_piece(tok);
                if piece.contains('\n') {
                    break;
                }
                out.push_str(piece);
                idx = self.llama.decode_step_multi(&[(0, tok, pos)])?[0];
            }
            Ok(out.trim().to_string())
        })();
        self.llama.clear_deadline();
        res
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

    /// Shared by automatic and explicit conversion.
    pub fn convert(&mut self, req: &ConvertRequest) -> Result<ConvertResult, String> {
        ConversionPipelineFsm::run(self, req)
    }

    /// Non-recursive pure-Japanese sub-segment decoder used by `ConversionPipelineFsm::ComposeMixedSegments`.
    /// When `after_ascii` is true and `kana` starts with a single case particle (e.g. `で` in
    /// `FSMでモデル化すべきですね`, `を` in `typoをチェック`), compares direct decoding against
    /// particle-split fresh-clause decoding (`p + decode_exact("", rest)`) with zero recursion!
    pub(crate) fn decode_pure_japanese_segment(
        &mut self,
        left_context: &str,
        kana: &str,
        req: &ConvertRequest,
        after_ascii: bool,
    ) -> Result<(Vec<String>, usize), String> {
        let norm = normalize_hiragana(kana);
        if norm.is_empty() {
            return Ok((vec![String::new()], 0));
        }
        let mut total_blocked = 0usize;
        let budget = Duration::from_millis(req.budget_ms.max(120) as u64);

        let direct_req = ConvertRequest {
            reading: norm.clone(),
            left_context: left_context.to_string(),
            raw_ascii: String::new(),
            private: req.private,
            max_candidates: 3,
            budget_ms: req.budget_ms.max(160),
            allow_typos: false,
        };
        self.llama.set_deadline(budget);
        let direct = self.decode_exact_beams(&norm, &direct_req, None);
        self.llama.clear_deadline();
        let (mut direct_beams, blk, _) = direct?;
        total_blocked += blk;

        if direct_beams.is_empty() {
            direct_beams = self.fallback_lattice_candidates(&norm, false, 3, -10.0);
        }

        // Particle-split comparison right after an ASCII span (`FSM` + `で` + `もでるかすべきですね`)
        let mut split_top: Option<(f32, String)> = None;
        if after_ascii {
            let mut chs = norm.chars();
            if let Some(first_p) = chs.next() {
                let rest = chs.as_str();
                if matches!(first_p, 'で' | 'を' | 'は' | 'が' | 'に' | 'の' | 'と' | 'も' | 'へ')
                    && rest.chars().count() >= 3
                {
                    let rest_req = ConvertRequest {
                        reading: rest.to_string(),
                        left_context: String::new(),
                        raw_ascii: String::new(),
                        private: req.private,
                        max_candidates: 2,
                        budget_ms: (req.budget_ms / 2).max(120),
                        allow_typos: false,
                    };
                    let half_budget = Duration::from_millis(rest_req.budget_ms as u64);
                    self.llama.set_deadline(half_budget);
                    let rest_decoded = self.decode_exact_beams(rest, &rest_req, None);
                    self.llama.clear_deadline();
                    if let Ok((rest_beams, rblk, _)) = rest_decoded {
                        total_blocked += rblk;
                        if let Some(best_rest) = rest_beams.into_iter().next() {
                            split_top =
                                Some((best_rest.score, format!("{first_p}{}", best_rest.text)));
                        }
                    }
                }
            }
        }

        let mut out: Vec<String> = Vec::with_capacity(4);
        let direct_first = direct_beams.first().cloned();
        if let Some((split_score, split_text)) = split_top {
            let direct_beats_split = direct_first.as_ref().is_some_and(|d| {
                if d.text == split_text {
                    return true;
                }
                d.score > split_score + 0.15
            });
            if direct_beats_split {
                for c in direct_beams {
                    if !out.contains(&c.text) {
                        out.push(c.text);
                    }
                }
                if !out.contains(&split_text) {
                    out.insert(out.len().min(1), split_text);
                }
            } else {
                out.push(split_text);
                for c in direct_beams {
                    if !out.contains(&c.text) {
                        out.push(c.text);
                    }
                }
            }
        } else {
            for c in direct_beams {
                if !out.contains(&c.text) {
                    out.push(c.text);
                }
            }
        }
        if out.is_empty() {
            out.push(norm);
        }
        Ok((out, total_blocked))
    }

    /// Pure decoding primitive returning exact candidates + blocked count + `is_chunked` flag.
    pub(crate) fn decode_exact_beams(
        &mut self,
        norm: &str,
        req: &ConvertRequest,
        pool: Option<&mut CandidatePool>,
    ) -> Result<(Vec<CandidateItem>, usize, bool), String> {
        match self.config.mode {
            DecoderMode::RawGreedy => {
                let (cands, blk) = self.convert_raw_greedy(norm, req)?;
                Ok((cands, blk, false))
            }
            DecoderMode::ReadingCursorBeam => {
                self.decode_reading_cursor_exact_beams(norm, req, pool)
            }
            DecoderMode::NeuralLattice => {
                let (cands, blk) = self.convert_neural_lattice(norm, req)?;
                Ok((cands, blk, false))
            }
            DecoderMode::HybridAlignBeam => {
                let (cands, blk) = self.convert_hybrid_align_beam(norm, req)?;
                Ok((cands, blk, false))
            }
        }
    }

    pub(crate) fn verify_correction(
        &mut self,
        norm: &str,
        context: &str,
        pool: &mut CandidatePool,
    ) -> ReadingSearch {
        let prompt = Self::format_v2_pua_prompt(context, norm, Some('\u{ee09}'), true, 64, 32);
        let Ok(prefix) = self.tokenize_prompt(&prompt) else {
            return ReadingSearch::Grammar;
        };
        let base = pool.primary_exact().map(|c| c.text.as_str());
        let limit = norm.chars().count() * 2 + 6;
        let Ok(mut draft) = self
            .llama
            .greedy_with_draft(&prefix, base.unwrap_or_default(), limit)
        else {
            return ReadingSearch::Grammar;
        };
        let text = draft.text.strip_suffix('。').unwrap_or(&draft.text);
        if text.is_empty() || text.chars().count() > limit - 2 || self.llama.is_aborted() {
            return ReadingSearch::Grammar;
        }
        let mut search = ReadingSearch::Grammar;
        let weak = !draft.confidence.reliable_mean();
        if base == Some(text) {
            if weak
                && pool
                    .primary_exact()
                    .is_some_and(|c| c.score < -std::f32::consts::LN_2)
            {
                search = ReadingSearch::Lexical;
            }
        } else if let Some(exact) = base.filter(|_| !Self::has_tail_kata_corruption(text)) {
            let delta = self.compare_naturalness_delta(context, exact, text);
            if self.llama.is_aborted() {
                return ReadingSearch::Grammar;
            }
            if delta.is_none_or(|d| d >= -0.75) {
                let aligner = ReadingAligner::new(&self.lexical.kanji, None);
                let verified = aligner.verifies_repair(norm, text);
                let unchanged = aligner.verify_surface(norm, text, 0).penalty == 0.;
                let japanese = |s: &str| {
                    s.chars().any(crate::reading_cursor::is_kanji)
                        && !s.chars().any(|c| c.is_ascii_alphanumeric())
                };
                let evidence = if unchanged
                    && japanese(exact)
                    && japanese(text)
                    && aligner.verify_surface(norm, exact, 0).penalty == 0.
                {
                    RepairEvidence::SameReading(draft.confidence)
                } else {
                    RepairEvidence::Tagged(draft.confidence)
                };
                if self.llama.is_aborted() {
                    return ReadingSearch::Grammar;
                }
                if pool.add_repair(
                    CandidateItem {
                        text: text.into(),
                        source: "kaeru_neural_typo".into(),
                        score: 0.,
                        edit_kind: EditKind::CommonSlip,
                        reading_verified: verified,
                    },
                    delta,
                    evidence,
                ) {
                    return ReadingSearch::Grammar;
                }
                if !unchanged || weak {
                    search = ReadingSearch::Lexical;
                }
            }
        }
        if let Some(alt) = self.local_repair(norm, text, &mut draft.alternatives) {
            if pool.primary_exact().is_none_or(|c| c.text != alt) && !self.llama.is_aborted() {
                pool.push(
                    CandidateLayer::VerifiedTypoRepair,
                    CandidateItem {
                        text: alt,
                        source: "kaeru_neural_typo".into(),
                        score: 0.,
                        edit_kind: EditKind::CommonSlip,
                        reading_verified: true,
                    },
                );
            }
        }
        search
    }

    fn local_repair(
        &self,
        norm: &str,
        text: &str,
        alternatives: &mut [(usize, i32, f32)],
    ) -> Option<String> {
        let aligner = ReadingAligner::new(&self.lexical.kanji, None);
        alternatives.sort_by(|a, b| a.2.total_cmp(&b.2));
        for &(at, token, _) in alternatives.iter() {
            if self.llama.is_aborted() {
                return None;
            }
            let other = if self.llama.is_eog(token) {
                ""
            } else {
                let piece = self.llama.token_piece(token);
                if piece.is_empty() {
                    continue;
                }
                piece
            };
            if other == "ー" {
                // A competing long vowel alone is weak evidence in borrowed words.
                let Some((left, right)) = text.split_at_checked(at) else {
                    continue;
                };
                let boundary = |c: char| !('ァ'..='ヺ').contains(&c) && c != 'ー';
                let word = format!(
                    "{}ー{}",
                    left.rsplit(boundary).next()?,
                    right.split(boundary).next()?
                );
                if !self
                    .lexical
                    .lexicon
                    .exact_lookup(&normalize_hiragana(&word), 4)
                    .iter()
                    .any(|e| e.surface == word)
                {
                    continue;
                }
            }
            if let Some(alt) = aligner.local_alternative(norm, text, at, other) {
                if alt != text && !Self::has_tail_kata_corruption(&alt) {
                    return Some(alt);
                }
            }
        }
        None
    }

    pub(crate) fn expand_readings(
        &mut self,
        norm: &str,
        req: &ConvertRequest,
        variants: &[(String, EditKind, f32)],
        pool: &mut CandidatePool,
    ) -> usize {
        let start = Instant::now();
        let budget = Duration::from_millis((req.budget_ms / 2).max(80) as u64);
        let mut blocked = 0;
        for (i, (reading, kind, _)) in variants.iter().take(2).enumerate() {
            if self.llama.is_aborted() || (i > 0 && start.elapsed() >= budget) {
                break;
            }
            let Ok((items, count)) =
                self.run_cursor_beam_for_reading(&req.left_context, reading, *kind, None, 0)
            else {
                continue;
            };
            blocked += count;
            let Some(mut item) = items.into_iter().max_by(|a, b| a.score.total_cmp(&b.score))
            else {
                continue;
            };
            let base = pool.primary_exact().map(|c| c.text.as_str());
            if base == Some(item.text.as_str())
                || Self::has_tail_kata_corruption(&item.text)
                || pool
                    .layer_items(CandidateLayer::VerifiedTypoRepair)
                    .iter()
                    .any(|c| c.text == item.text)
            {
                continue;
            }
            let delta = base.and_then(|exact| {
                self.compare_naturalness_delta(&req.left_context, exact, &item.text)
            });
            let katakana = base.is_some_and(|text| {
                text != norm && text.chars().all(|c| ('\u{30a0}'..='\u{30ff}').contains(&c))
            });
            let minimum = match (kind, katakana) {
                (EditKind::TrailingSlip, _) if item.reading_verified && item.score >= -0.5 => {
                    f32::NEG_INFINITY
                }
                (EditKind::AdjacentKey, true) => -1.5,
                (EditKind::AdjacentKey, false) => 1.5,
                (_, true) => f32::NEG_INFINITY,
                _ => -0.35,
            };
            if !self.llama.is_aborted() && delta.is_none_or(|d| d >= minimum) {
                item.score = 0.;
                item.source = "kaeru_neural_typo".into();
                pool.add_repair(item, delta, RepairEvidence::Manual);
            }
        }
        blocked
    }

    pub(crate) fn rescore_and_disambiguate_exact(
        &mut self,
        norm: &str,
        req: &ConvertRequest,
        exact_beams: &mut [CandidateItem],
        pool: &mut CandidatePool,
    ) {
        if exact_beams.len() < 2 {
            return;
        }
        // Optional Stage-2 Pro Rescore OR Kaeru-Core Self Rescore (when top beams are close)
        if self.has_rescorer() && self.config.rescore_alpha > 0.0 {
            let margin = exact_beams[0].score - exact_beams[1].score;
            if margin < self.config.rescore_skip_margin {
                let top_n = exact_beams.len().min(6);
                self.apply_pro_rescore(
                    &req.left_context,
                    norm,
                    &mut exact_beams[..top_n],
                    req.budget_ms,
                    pool,
                );
                exact_beams[..top_n].sort_by(|a, b| b.score.total_cmp(&a.score));
            }
        } else if !self.has_rescorer()
            && (matches!(
                self.config.prompt_format,
                PromptFormat::KaeruCoreV1 | PromptFormat::KaeruCoreV2 | PromptFormat::KaeruCoreV3
            ) || self.llama.is_kaeru_v2()
                || self.llama.has_v2_pua_tags())
            && self.config.self_rescore_alpha > 0.0
            && !self.llama.is_aborted()
        {
            let margin = exact_beams[0].score - exact_beams[1].score;
            if margin < self.config.rescore_skip_margin {
                let top_n = exact_beams.len().min(6);
                self.apply_self_rescore(&req.left_context, norm, &mut exact_beams[..top_n], pool);
                exact_beams[..top_n].sort_by(|a, b| b.score.total_cmp(&a.score));
            }
        }
    }

    /// Emergency SudachiDict lattice fallback used when neural beam search returns empty.
    pub(crate) fn fallback_lattice_candidates(
        &self,
        norm: &str,
        allow_typos: bool,
        max_candidates: usize,
        base_score: f32,
    ) -> Vec<CandidateItem> {
        let personal = self.lexical.personal();
        let builder = LatticeBuilder::new(&self.lexical.lexicon, Some(&personal));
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

    /// Data-driven Japanese Kanji familiarity rank using the loaded neural tokenizer's BPE/Unigram vocab
    /// (zero hardcoded character lists, +0 MiB RAM):
    ///   - `(0, tok_id)`: single-token everyday Kanji (`高`, `行`, `正`, `清`, `精`) ordered by frequency
    ///   - `(1, cp)`: rare / archaic JIS Level-3/4 kanji (`丂`, `伉`, `羹`, `闔`) that fall back to UTF-8 bytes
    fn single_kanji_freq_key(&self, ch: char) -> (u8, u32) {
        let mut buf = [0u8; 4];
        let s = ch.encode_utf8(&mut buf);
        if let Ok(toks) = self.llama.tokenize(s, false, false) {
            if toks.len() == 1 {
                return (0, toks[0].max(0) as u32);
            }
        }
        (1, ch as u32)
    }

    /// Returns single-kanji & kyujitai/itaiji candidates ordered by a vocab-normalized
    /// reading-priority × corpus-frequency score:
    /// - Bucket 0: everyday single-token CJK ideographs ordered by `tok_id + rank * (n_vocab / 24)`
    ///   so primary & frequent on/kun readings (`高, 校, 行, 光, 広, 帰, 器, 季, 紀, 記, 基, 貴`)
    ///   naturally outrank incidental/nanori readings (`日, 国, 子, 心, 公, 置`) AND rare classical kanji!
    /// - Bucket 1: non-ideograph marks (`々`) that are single-token
    /// - Bucket 2: rare JIS Level-3/4 kanji & Kyujitai/Itaiji (`髙, 丂, 伉, 羹, 闔`)
    pub(crate) fn ordered_tankanji_candidates(&self, reading: &str, base_score: f32) -> Vec<CandidateItem> {
        let is_kanji_ideograph = |c: char| {
            matches!(
                c,
                '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}' | '\u{F900}'..='\u{FAFF}'
            )
        };
        let n_vocab = self.llama.n_vocab().max(1000) as u32;
        // On Kaeru v2 (`V=14,336` JIS-ordered atomic kanji), reading rank priority must dominate over JIS order.
        let rank_step = if self.llama.has_v2_pua_tags() {
            (n_vocab / 4).max(2000)
        } else {
            (n_vocab / 24).max(160)
        };
        let mut items: Vec<((u8, u32), char)> = self
            .tankanji
            .lookup_ranked(reading)
            .iter()
            .map(|&(rank, ch)| {
                let (is_rare, freq_key) = self.single_kanji_freq_key(ch);
                let key = if is_rare == 0 && is_kanji_ideograph(ch) {
                    (0u8, freq_key.saturating_add((rank as u32).saturating_mul(rank_step)))
                } else if is_rare == 0 {
                    (1u8, freq_key.saturating_add((rank as u32).saturating_mul(rank_step)))
                } else {
                    (2u8, (rank as u32).saturating_mul(100_000).saturating_add(freq_key))
                };
                (key, ch)
            })
            .collect();
        items.sort_unstable_by_key(|&(key, _)| key);
        items
            .into_iter()
            .enumerate()
            .map(|(i, (_, ch))| CandidateItem {
                text: ch.to_string(),
                source: "tankanji".into(),
                score: base_score - (i as f32) * 0.01,
                edit_kind: EditKind::Exact,
                reading_verified: true,
            })
            .collect()
    }

    /// Returns clean SudachiDict exact homophones ordered for rich Kanji variety:
    ///   Tier 1: Common Kanji compounds & everyday standalone 1-char Kanji (`pos_cat != 2`, low cost + frequent BPE token)
    ///   Tier 2: Common non-Kanji kana words (`pos_cat != 2`, no ASCII)
    ///   Tier 3: High-cost / rare single-Kanji (`圻, 癸, 綺, 亢, 侯, 恍, 羹, 汞, 闔`), proper nouns (`pos_cat == 2`), & ASCII entries (`say`)
    /// Prevents archaic single-kanji, obscure surnames (`波志`/`波紫`), and English entries (`say`)
    /// from pushing everyday Kanji (`高`, `校`, `行`, `光`, `帰`, `正`, `清`, `精`, `期待`, `機体`) off Page 1–2!
    pub(crate) fn ordered_lexicon_homophones(
        &self,
        reading: &str,
        limit: usize,
        max_cost: i16,
    ) -> (Vec<String>, Vec<String>, Vec<String>) {
        let mut tier1_common_kanji = Vec::new();
        let mut tier1_rare_kanji = Vec::new();
        let mut tier2_kana = Vec::new();
        let mut tier3_proper_other = Vec::new();
        let mut seen = HashSet::new();
        // On Kaeru v2 (`V=14,336` JIS-ordered vocab), JIS Level-1 everyday kanji end at token ID 4109 (`腕`),
        // while JIS Level-2 rare kanji start at 4110 (`弌`).
        let common_tok_cutoff = if self.llama.has_v2_pua_tags() {
            4109u32
        } else {
            ((self.llama.n_vocab().max(1000) * 55) / 100).max(1000) as u32
        };
        let has_kanji = |s: &str| {
            s.chars()
                .any(|c| matches!(c, '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}'))
        };
        for entry in self.lexical.lexicon.exact_lookup(reading, limit.max(64)) {
            if entry.cost > max_cost
                || is_noisy_lexicon_surface(&entry.surface, reading)
                || !seen.insert(entry.surface.clone())
            {
                continue;
            }
            if entry.pos_cat != 2 && has_kanji(&entry.surface) {
                let mut chs = entry.surface.chars();
                let is_low_priority_single = match (chs.next(), chs.next()) {
                    (Some(c), None) => {
                        let (is_rare, tok_id) = self.single_kanji_freq_key(c);
                        is_rare != 0 || tok_id > common_tok_cutoff || entry.cost > 6800
                    }
                    _ => false,
                };
                if is_low_priority_single {
                    tier1_rare_kanji.push(entry.surface);
                } else {
                    tier1_common_kanji.push(entry.surface);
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

    /// Segments a converted surface into natural Japanese bunsetsu `(reading, surface, per_segment_candidates)`,
    /// reusing the exact same `CandidatePool` layer invariants as full-utterance conversion!
    pub fn segment_and_candidates(
        &self,
        reading: &str,
        surface: &str,
        private: bool,
        max_per_seg: usize,
    ) -> Vec<(String, String, Vec<CandidateItem>)> {
        let personal = (!private).then(|| self.lexical.personal());
        let segs = crate::segmenter::segment_surface(
            reading,
            surface,
            &self.lexical.kanji,
            personal.as_deref(),
        );
        let limit = max_per_seg.clamp(4, 64);
        const PARTICLES: &[&str] = &[
            "から", "まで", "ので", "けど", "より", "など", "では", "には", "とは", "ても", "でも",
            "は", "が", "を", "に", "で", "と", "の", "へ", "も", "て", "ば", "し", "か", "ね", "よ",
        ];
        segs.into_iter()
            .map(|(seg_r, seg_s)| {
                let mut pool = CandidatePool::new();
                pool.push(
                    CandidateLayer::PrimaryExact,
                    CandidateItem {
                        text: seg_s.clone(),
                        source: "cursor_beam".into(),
                        score: 0.0,
                        edit_kind: EditKind::Exact,
                        reading_verified: true,
                    },
                );
                let norm_r = normalize_hiragana(&seg_r);
                if let Some(p) = &personal {
                    for hit in p.exact_matches(&norm_r) {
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
                for rw in crate::rewriters::run_rewriters(&norm_r, &self.config.rewriters) {
                    let layer = if rw.source == "delegate_calc" {
                        CandidateLayer::ExplicitDelegate
                    } else {
                        CandidateLayer::ContextualAltsAndRewrites
                    };
                    pool.push(layer, rw);
                }
                // 1. Common Kanji exact-word homophones
                let (t1, t2, t3) = self.ordered_lexicon_homophones(&norm_r, limit.max(64), 12500);
                for (i, surf) in t1.into_iter().enumerate() {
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
                // 2. Clean stem + trailing particle Kanji homophones (`てんきが` -> `天気が / 転記が / 転機が`,
                //    `にかいは` -> `2回は / ２回は / 二回は / 2階は`)
                for &part in PARTICLES {
                    if let Some(stem) = norm_r.strip_suffix(part) {
                        if !stem.is_empty() {
                            if self.config.rewriters.number_format {
                                for (i, surf) in crate::rewriters::japanese_counter_candidates(stem)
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
                            let (st1, st2, _) =
                                self.ordered_lexicon_homophones(stem, limit.max(48), 11500);
                            for (i, surf) in st1.into_iter().chain(st2).enumerate() {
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
                            if stem.chars().count() <= 4 {
                                for tk in self.ordered_tankanji_candidates(stem, -8.0) {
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
                            }
                            break;
                        }
                    }
                }
                // 3. Exhaustive frequency-ordered single-kanji & kyujitai/itaiji
                if norm_r.chars().count() <= 6 {
                    for tk in self.ordered_tankanji_candidates(&norm_r, -12.0) {
                        pool.push(CandidateLayer::RankedTankanji, tk);
                    }
                }
                // 4. Clean kana & proper-noun tail
                for (i, surf) in t2.into_iter().chain(t3).enumerate() {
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
                // 5. Guaranteed hiragana & katakana tail literals
                for lit in [norm_r.clone(), to_katakana(&norm_r)] {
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
                (seg_r, seg_s, cands)
            })
            .collect()
    }

    /// Detects unnatural tail beam corruption where hiragana is followed by 1-2 stray katakana
    /// characters (e.g. `きのうはあめだっタ`, `わたしはがくせいでス`, `おはよう → おはよウ`).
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
        if (1..=2).contains(&tail_kata) {
            let before_idx = chars.len() - tail_kata - 1;
            if is_hira(chars[before_idx]) {
                return true;
            }
        }
        false
    }

    /// Unconstrained raw greedy generation (baseline showing raw LLM output + hallucination rate).
    fn convert_raw_greedy(
        &mut self,
        norm: &str,
        req: &ConvertRequest,
    ) -> Result<(Vec<CandidateItem>, usize), String> {
        let prompt = self.format_prompt(&req.left_context, norm);
        let prefix = self.tokenize_prompt(&prompt)?;
        let last_idx = self.llama.eval_prefix_cached(&prefix)?;
        let max_steps = (norm.chars().count() * 2 + 8).min(384);
        let mut text = String::new();
        let mut score = 0.0f32;
        let mut cur_logits_idx = last_idx;

        for pos in (prefix.len() as i32..).take(max_steps) {
            if self.llama.is_aborted() {
                break;
            }
            let logits = self.llama.logits_slice(cur_logits_idx)?;
            let top = top_k_log_probs(logits, 1);
            let Some(&(tok, lp)) = top.first() else {
                break;
            };
            if self.llama.is_stop_token(tok) {
                break;
            }
            text.push_str(self.llama.token_piece(tok));
            score += lp;
            let idxs = match self.llama.decode_step_multi(&[(0, tok, pos)]) {
                Ok(v) => v,
                Err(_) => break,
            };
            cur_logits_idx = idxs[0];
        }

        let mut out = Vec::new();
        if !text.is_empty() {
            let personal = self.lexical.personal();
            let aligner = ReadingAligner::new(&self.lexical.kanji, Some(&personal));
            let rep = aligner.verify_surface(norm, &text, if req.allow_typos { 1 } else { 0 });
            out.push(CandidateItem {
                text,
                source: "raw_greedy".into(),
                score,
                edit_kind: if rep.typo_edits > 0 {
                    EditKind::CommonSlip
                } else {
                    EditKind::Exact
                },
                reading_verified: rep.complete,
            });
        }
        self.append_lattice_tail(norm, req.allow_typos, req.max_candidates, &mut out);
        Ok((out, 0))
    }

    /// Strategy B exact-beam primitive: Reading-Cursor Synchronized Speculative Beam Decoding.
    /// Automatically chunks long readings (>56/60 chars) along Viterbi morpheme boundaries.
    /// Post-decoding typo evaluation, rescoring, GraphRAG, and Kanji enrichment are handled
    /// cleanly by `ConversionPipelineFsm`.
    fn decode_reading_cursor_exact_beams(
        &mut self,
        norm: &str,
        req: &ConvertRequest,
        pool: Option<&mut CandidatePool>,
    ) -> Result<(Vec<CandidateItem>, usize, bool), String> {
        let is_kaeru_core = matches!(
            self.config.prompt_format,
            PromptFormat::KaeruCoreV1 | PromptFormat::KaeruCoreV2 | PromptFormat::KaeruCoreV3
        );
        let (trigger_len, max_chunk) = if is_kaeru_core {
            (56usize, 52usize)
        } else {
            (60usize, 52usize)
        };
        if norm.chars().count() > trigger_len {
            let chunks = crate::segmenter::split_reading_chunks_with_lexicon(
                norm,
                max_chunk,
                &self.lexical.lexicon,
            );
            if chunks.len() > 1 {
                let (cands, blk) = self.decode_chunked_exact_beams(&chunks, req)?;
                return Ok((cands, blk, true));
            }
        }
        let (cands, blk) = self.decode_single_exact_beam(norm, req, pool)?;
        Ok((cands, blk, false))
    }

    fn decode_chunked_exact_beams(
        &mut self,
        chunks: &[String],
        req: &ConvertRequest,
    ) -> Result<(Vec<CandidateItem>, usize), String> {
        let saved_bw = self.config.beam_width;
        self.config.beam_width = saved_bw.min(4);

        let mut total_blocked = 0usize;
        let mut running_left = req.left_context.clone();
        let mut chunk_cands: Vec<Vec<CandidateItem>> = Vec::with_capacity(chunks.len());

        for chunk in chunks {
            if self.llama.is_aborted() {
                let mut fb = self.fallback_lattice_candidates(chunk, false, 3, -5.0);
                if fb.is_empty() {
                    fb.push(CandidateItem {
                        text: chunk.clone(),
                        source: "literal".into(),
                        score: -10.0,
                        edit_kind: EditKind::Exact,
                        reading_verified: true,
                    });
                }
                running_left.push_str(&fb[0].text);
                chunk_cands.push(fb);
                continue;
            }

            let sub_req = ConvertRequest {
                reading: chunk.clone(),
                left_context: running_left.clone(),
                raw_ascii: String::new(),
                private: req.private,
                max_candidates: 4,
                budget_ms: req.budget_ms,
                allow_typos: req.allow_typos,
            };
            let (mut cands, blk) = self
                .decode_single_exact_beam(chunk, &sub_req, None)
                .unwrap_or_default();
            total_blocked += blk;
            if cands.is_empty() {
                cands = self.fallback_lattice_candidates(chunk, false, 3, -5.0);
            }
            if cands.is_empty() {
                cands.push(CandidateItem {
                    text: chunk.clone(),
                    source: "literal".into(),
                    score: -10.0,
                    edit_kind: EditKind::Exact,
                    reading_verified: true,
                });
            }
            running_left.push_str(&cands[0].text);
            chunk_cands.push(cands);
        }

        self.config.beam_width = saved_bw;

        crate::release_metrics::record_chunks(&chunk_cands);
        // Assemble primary full-sentence candidate + top single-chunk alternate sentences
        let mut out: Vec<CandidateItem> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let top1_text: String = chunk_cands.iter().map(|v| v[0].text.as_str()).collect();
        let top1_score: f32 = chunk_cands.iter().map(|v| v[0].score).sum();
        let top1_edit = chunk_cands
            .iter()
            .find(|v| v[0].edit_kind != EditKind::Exact)
            .map(|v| v[0].edit_kind)
            .unwrap_or(EditKind::Exact);
        if seen.insert(top1_text.clone()) {
            out.push(CandidateItem {
                text: top1_text,
                source: "cursor_beam_chunked".into(),
                score: top1_score,
                edit_kind: top1_edit,
                reading_verified: true,
            });
        }

        // Generate alternate full-sentence hypotheses by swapping the 2nd candidate of ambiguous chunks
        let mut alt_swaps: Vec<(usize, f32)> = chunk_cands
            .iter()
            .enumerate()
            .filter_map(|(i, v)| {
                if v.len() >= 2 && v[1].text != v[0].text {
                    Some((i, v[0].score - v[1].score))
                } else {
                    None
                }
            })
            .collect();
        alt_swaps.sort_by(|a, b| a.1.total_cmp(&b.1));
        for (swap_idx, delta) in alt_swaps.into_iter().take(4) {
            let mut text = String::new();
            for (ci, v) in chunk_cands.iter().enumerate() {
                if ci == swap_idx {
                    text.push_str(&v[1].text);
                } else {
                    text.push_str(&v[0].text);
                }
            }
            if seen.insert(text.clone()) {
                out.push(CandidateItem {
                    text,
                    source: "cursor_beam_chunked".into(),
                    score: top1_score - delta.max(0.1),
                    edit_kind: EditKind::Exact,
                    reading_verified: true,
                });
            }
        }
        Ok((out, total_blocked))
    }

    fn decode_single_exact_beam(
        &mut self,
        norm: &str,
        req: &ConvertRequest,
        pool: Option<&mut CandidatePool>,
    ) -> Result<(Vec<CandidateItem>, usize), String> {
        let (mut exact_done, blocked) = self.run_cursor_beam_for_reading(
            &req.left_context,
            norm,
            EditKind::Exact,
            pool,
            if req.allow_typos {
                self.config.max_typo_edits
            } else {
                0
            },
        )?;
        exact_done.sort_by(|a, b| b.score.total_cmp(&a.score));
        let mut dedup: Vec<CandidateItem> = Vec::with_capacity(exact_done.len());
        let mut seen = HashSet::new();
        for item in exact_done {
            if seen.insert(item.text.clone()) {
                dedup.push(item);
            }
        }
        Ok((dedup, blocked))
    }

    fn apply_pro_rescore(
        &mut self,
        left_context: &str,
        reading_hira: &str,
        cands: &mut [CandidateItem],
        budget_ms: u32,
        pool: &mut CandidatePool,
    ) {
        let Some(rescorer) = self.rescorer.as_mut() else {
            return;
        };
        if cands.len() < 2 {
            return;
        }
        let is_zenz = self.config.prompt_format == PromptFormat::ZenzV3
            && rescorer.n_vocab() == self.llama.n_vocab();
        if is_zenz && cands.iter().any(|c| c.edit_kind != EditKind::Exact) {
            // Do not penalize typo-repaired candidates against the uncorrected typo reading.
            return;
        }
        let raw_left = left_context.split(" ||| ").next().unwrap_or("");
        let left_tail: String = if is_zenz {
            Self::sanitize_zenz_left_context(left_context, 48)
        } else {
            raw_left
                .chars()
                .rev()
                .take(80)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect()
        };
        let conversion_profile = self.config.conversion_profile.clone();
        rescorer.set_deadline(Duration::from_millis(budget_ms.max(50) as u64));
        let res = (|| -> Result<Vec<f32>, String> {
            if is_zenz {
                // Native zenz PUA Prefill-Only Reranking: scores exact P_rescorer(cand + EOS | \uee03profile\uee02left\uee07right\uee00reading\uee01)
                // in ONE batched prefill pass (no autoregressive generation!).
                let prompt = Self::format_zenz_v3_prompt(
                    left_context,
                    reading_hira,
                    &conversion_profile,
                    48,
                    32,
                );
                let pref = rescorer.tokenize_prompt_str(&prompt)?;
                let mut sufs = Vec::with_capacity(cands.len());
                for c in cands.iter() {
                    sufs.push(rescorer.tokenize(&c.text, false, false)?);
                }
                rescorer.score_suffixes_against_prefix(&pref, &sufs, true)
            } else if left_tail.is_empty() {
                // Clean unconditional `P_LM(candidate | <doc_sep>)` handling both BOS-prefixed and BOS-less (EOS-sep) models
                if !rescorer.add_bos() {
                    let sep_pref = vec![rescorer.eos_token()];
                    let mut sufs = Vec::with_capacity(cands.len());
                    for c in cands.iter() {
                        sufs.push(rescorer.tokenize(&c.text, false, false)?);
                    }
                    rescorer.score_suffixes_against_prefix(&sep_pref, &sufs, false)
                } else {
                    let mut pref: Option<Vec<i32>> = None;
                    let mut sufs = Vec::with_capacity(cands.len());
                    for c in cands.iter() {
                        let full_toks = rescorer.tokenize(&c.text, true, false)?;
                        if full_toks.len() >= 2 {
                            if pref.is_none() {
                                pref = Some(vec![full_toks[0]]);
                            }
                            sufs.push(full_toks[1..].to_vec());
                        } else {
                            sufs.push(full_toks);
                        }
                    }
                    let Some(bos_pref) = pref else {
                        crate::release_metrics::record_failure();
                        return Err("empty BOS prefix".into());
                    };
                    rescorer.score_suffixes_against_prefix(&bos_pref, &sufs, false)
                }
            } else {
                let prompt = left_tail.replace('\n', " ");
                let pref = rescorer.tokenize(&prompt, true, false)?;
                let mut sufs = Vec::with_capacity(cands.len());
                for c in cands.iter() {
                    // Tokenize `prompt + c.text` together to avoid SentencePiece inserting a phantom
                    // leading `▁` space mid-sentence between `left_context` and `c.text`!
                    let full_str = format!("{prompt}{}", c.text);
                    let full_toks = rescorer.tokenize(&full_str, true, false)?;
                    let mut lcp = 0usize;
                    let max_lcp = pref.len().min(full_toks.len());
                    while lcp < max_lcp && pref[lcp] == full_toks[lcp] {
                        lcp += 1;
                    }
                    if lcp == pref.len() && full_toks.len() > pref.len() {
                        sufs.push(full_toks[pref.len()..].to_vec());
                    } else {
                        // Boundary token merged with end of prompt: fall back to direct suffix tokenization
                        // stripping any synthetic leading `▁` space token if present.
                        let mut direct = rescorer.tokenize(&c.text, false, false)?;
                        if direct.len() > 1 && rescorer.token_piece(direct[0]) == " " {
                            direct.remove(0);
                        }
                        sufs.push(direct);
                    }
                }
                rescorer.score_suffixes_against_prefix(&pref, &sufs, false)
            }
        })();
        rescorer.clear_deadline();
        if let Ok(lm_scores) = res {
            Self::apply_rescore(
                cands,
                lm_scores,
                self.config.rescore_alpha,
                is_zenz,
                reading_hira,
                pool,
            );
        }
    }

    /// Single-model `DELEGATE:DEEP_RETHINK` self-rescoring using the unified Kaeru-Core model's
    /// teacher-distilled plain Japanese continuation likelihood `P_LM(candidate | left_context)`.
    fn apply_self_rescore(
        &mut self,
        left_context: &str,
        reading_hira: &str,
        cands: &mut [CandidateItem],
        pool: &mut CandidatePool,
    ) {
        if cands.len() < 2 || self.llama.is_aborted() {
            return;
        }
        let left_tail = Self::sanitize_zenz_left_context(left_context, 64);
        let res = (|| -> Result<Vec<f32>, String> {
            if left_tail.is_empty() {
                // Unconditional `P_LM(candidate | <doc_sep>)` handling both BOS-prefixed and BOS-less models
                if !self.llama.add_bos() {
                    let sep_pref = vec![self.llama.eos_token()];
                    let mut sufs = Vec::with_capacity(cands.len());
                    for c in cands.iter() {
                        sufs.push(self.llama.tokenize(&c.text, false, false)?);
                    }
                    self.llama
                        .score_suffixes_against_prefix(&sep_pref, &sufs, false)
                } else {
                    let mut pref: Option<Vec<i32>> = None;
                    let mut sufs = Vec::with_capacity(cands.len());
                    for c in cands.iter() {
                        let full_toks = self.llama.tokenize(&c.text, true, false)?;
                        if full_toks.len() >= 2 {
                            if pref.is_none() {
                                pref = Some(vec![full_toks[0]]);
                            }
                            sufs.push(full_toks[1..].to_vec());
                        } else {
                            sufs.push(full_toks);
                        }
                    }
                    let Some(bos_pref) = pref else {
                        crate::release_metrics::record_failure();
                        return Err("empty BOS prefix".into());
                    };
                    self.llama
                        .score_suffixes_against_prefix(&bos_pref, &sufs, false)
                }
            } else {
                // Continuation `P_LM(candidate | left_tail)` without forcing document-start `▁`
                // (empirically +1.0pt on `ctx`, matching mid-sentence `left_tail` slices cleanly).
                let prompt = left_tail.replace('\n', " ");
                let add_bos = self.llama.add_bos();
                let pref = self.llama.tokenize(&prompt, add_bos, false)?;
                let mut sufs = Vec::with_capacity(cands.len());
                for c in cands.iter() {
                    let full_str = format!("{prompt}{}", c.text);
                    let full_toks = self.llama.tokenize(&full_str, add_bos, false)?;
                    let mut lcp = 0usize;
                    let max_lcp = pref.len().min(full_toks.len());
                    while lcp < max_lcp && pref[lcp] == full_toks[lcp] {
                        lcp += 1;
                    }
                    if lcp == pref.len() && full_toks.len() > pref.len() {
                        sufs.push(full_toks[pref.len()..].to_vec());
                    } else {
                        let mut direct = self.llama.tokenize(&c.text, false, false)?;
                        if direct.len() > 1 && self.llama.token_piece(direct[0]) == " " {
                            direct.remove(0);
                        }
                        sufs.push(direct);
                    }
                }
                self.llama
                    .score_suffixes_against_prefix(&pref, &sufs, false)
            }
        })();
        if let Ok(lm_scores) = res {
            Self::apply_rescore(
                cands,
                lm_scores,
                self.config.self_rescore_alpha,
                false,
                reading_hira,
                pool,
            );
        }
    }

    fn apply_rescore(
        cands: &mut [CandidateItem],
        scores: Vec<f32>,
        alpha: f32,
        blend: bool,
        reading: &str,
        pool: &mut CandidatePool,
    ) {
        let mean = scores.iter().sum::<f32>() / scores.len() as f32;
        if !mean.is_finite() || !alpha.is_finite() {
            return;
        }
        let len = reading.chars().count().max(1) as f32;
        let weight = if blend { alpha.clamp(0.0, 1.0) } else { alpha };
        for (c, score) in cands.iter_mut().zip(scores) {
            let delta = weight * (score - mean);
            // Keep the search anchor's existing blend, but only the rescorer's
            // own centered evidence participates in final ranking.
            if blend {
                c.score = (1.0 - weight) * c.score + weight * score;
            } else {
                c.score += delta;
            }
            if c.edit_kind == EditKind::Exact && c.reading_verified {
                // The beam order already includes this rescore. Bound its secondary
                // effect on alternatives so it cannot reverse its own chosen leader.
                pool.support(&c.text, 0.0, (delta / len).clamp(-0.15, 0.15));
            }
        }
    }

    fn run_cursor_beam_for_reading(
        &mut self,
        left_context: &str,
        reading: &str,
        base_edit_kind: EditKind,
        pool: Option<&mut CandidatePool>,
        inline_max_typos: u8,
    ) -> Result<(Vec<CandidateItem>, usize), String> {
        let rchars: Vec<char> = reading.chars().collect();
        let rlen = rchars.len();
        let prompt = self.format_prompt(left_context, reading);
        let prefix = self.tokenize_prompt(&prompt)?;
        let first_idx = self.llama.eval_prefix_cached(&prefix)?;
        let prefix_len = prefix.len() as i32;

        let beam_w = self
            .config
            .beam_width
            .clamp(1, (self.llama.n_seq_max() as usize).saturating_sub(1).max(1));
        let top_k = if matches!(
            self.config.prompt_format,
            PromptFormat::KaeruCoreV1 | PromptFormat::KaeruCoreV2 | PromptFormat::KaeruCoreV3
        ) || self.llama.has_v2_pua_tags()
        {
            self.config.top_k_per_step.max(48).clamp(8, 64)
        } else {
            self.config.top_k_per_step.clamp(8, 64)
        };
        let max_steps = (rlen * 2 + 8).min(384);

        #[derive(Clone)]
        struct Beam {
            seq_id: i32,
            pos: i32,
            text: String,
            log_prob: f32,
            cursor: CursorState,
        }

        let personal = self.lexical.personal();
        let aligner = ReadingAligner::new(&self.lexical.kanji, Some(&personal));
        let mut blocked = 0usize;
        let mut finished: Vec<CandidateItem> = Vec::new();
        let mut eos_log_probs = Vec::new();
        let mut finish = |beam: &Beam, lp: f32, eog: bool| {
            let (edits, penalty) = beam.cursor.complete_penalty(rlen)?;
            if !eog && (base_edit_kind != EditKind::Exact || edits > 0) {
                return None;
            }
            let log_prob = beam.log_prob + lp;
            if pool.is_some() {
                eos_log_probs.push(log_prob);
            }
            Some(CandidateItem {
                text: beam.text.clone(),
                source: "cursor_beam".into(),
                score: log_prob - penalty,
                edit_kind: if base_edit_kind != EditKind::Exact {
                    base_edit_kind
                } else if edits > 0 {
                    EditKind::CommonSlip
                } else {
                    EditKind::Exact
                },
                reading_verified: true,
            })
        };

        // Expand Step 0 directly from prefix logits on seq 0
        let first_top = top_k_log_probs(self.llama.logits_slice(first_idx)?, top_k);
        let mut next_proposals: Vec<(i32, i32, i32, String, f32, CursorState)> = Vec::new();
        let init_cursor = CursorState::initial();
        for (tok, lp) in first_top {
            if self.llama.is_stop_token(tok) {
                continue;
            }
            let raw_piece = self.llama.token_piece(tok);
            let piece = if matches!(
                self.config.prompt_format,
                PromptFormat::KaeruCoreV1 | PromptFormat::KaeruCoreV2 | PromptFormat::KaeruCoreV3
            ) {
                raw_piece.strip_prefix(' ').unwrap_or(raw_piece)
            } else {
                raw_piece
            };
            if piece.is_empty() {
                if matches!(
                    self.config.prompt_format,
                    PromptFormat::KaeruCoreV1
                        | PromptFormat::KaeruCoreV2
                        | PromptFormat::KaeruCoreV3
                ) && raw_piece == " "
                {
                    // SentencePiece leading `▁` prefix token before first target token
                    next_proposals.push((0, tok, prefix_len, String::new(), lp, init_cursor.clone()));
                }
                continue;
            }
            let next_cur = aligner.advance(&rchars, &init_cursor, piece, inline_max_typos);
            if !next_cur.is_alive() {
                blocked += 1;
                continue;
            }
            next_proposals.push((
                0,
                tok,
                prefix_len,
                piece.to_string(),
                lp,
                next_cur,
            ));
        }
        next_proposals.sort_by(|a, b| {
            let sa = a.4 - a.5.min_penalty();
            let sb = b.4 - b.5.min_penalty();
            sb.total_cmp(&sa)
        });
        next_proposals.truncate(beam_w);
        // Dynamic Beam Pruning at Step 0: drop ultra-low-probability tail beams
        let prune_margin = self.config.beam_prune_margin.max(0.5);
        if next_proposals.len() > 1 {
            let top0 = next_proposals[0].4 - next_proposals[0].5.min_penalty();
            next_proposals.retain(|p| (p.4 - p.5.min_penalty()) >= top0 - prune_margin);
        }

        let mut active: Vec<Beam> = Vec::with_capacity(beam_w);
        let mut step_items: Vec<(i32, i32, i32)> = Vec::with_capacity(beam_w);
        for (bi, (_, tok, pos, txt, lp, cur)) in next_proposals.into_iter().enumerate() {
            let seq_id = (bi + 1) as i32;
            self.llama.cp_seq(0, seq_id, 0, prefix_len);
            step_items.push((seq_id, tok, pos));
            active.push(Beam {
                seq_id,
                pos: pos + 1,
                text: txt,
                log_prob: lp,
                cursor: cur,
            });
        }

        // Track free/reusable sequence pool: we use seq IDs 1..=beam_w (and copy via temp slots if needed)
        // Since we have up to `n_seq_max` slots, for clean parent->child KV branching we alternate
        // between two banks if `n_seq_max >= 2*beam_w + 1`, otherwise copy in topological order.
        let use_two_banks = beam_w > 1 && (self.llama.n_seq_max() as usize) > 2 * beam_w;
        let mut cur_bank = 0usize;

        for _step in 1..max_steps {
            if active.is_empty() || self.llama.is_aborted() {
                break;
            }
            let logit_idxs = match self.llama.decode_step_multi(&step_items) {
                Ok(v) => v,
                Err(_) => break,
            };

            // Collect top-K expansions for all active beams
            struct Proposal {
                parent_idx: usize,
                tok: i32,
                text: String,
                log_prob: f32,
                cursor: CursorState,
            }
            let mut proposals: Vec<Proposal> = Vec::new();
            let mut seen_texts: HashSet<String> = HashSet::new();

            for (bi, beam) in active.iter().enumerate() {
                let top = top_k_log_probs(self.llama.logits_slice(logit_idxs[bi])?, top_k);
                let mut best_continuation = f32::NEG_INFINITY;
                for (tok, lp) in top {
                    if self.llama.is_stop_token(tok) {
                        if let Some(item) = finish(beam, lp, self.llama.is_eog(tok)) {
                            finished.push(item);
                        } else {
                            // Premature EOS (e.g. `やきかき -> 下記`) blocked mid-decoding!
                            blocked += 1;
                        }
                        continue;
                    }
                    // Alignment only subtracts penalties. Stop tokens still finish independently.
                    if beam_w == 1 && beam.log_prob + lp <= best_continuation {
                        continue;
                    }
                    let piece = self.llama.token_piece(tok);
                    if piece.is_empty() {
                        continue;
                    }
                    let next_cur = aligner.advance(&rchars, &beam.cursor, piece, inline_max_typos);
                    if !next_cur.is_alive() {
                        blocked += 1;
                        continue;
                    }
                    let mut next_text = beam.text.clone();
                    next_text.push_str(piece);
                    if seen_texts.insert(next_text.clone()) {
                        if beam_w == 1 {
                            best_continuation =
                                best_continuation.max(beam.log_prob + lp - next_cur.min_penalty());
                        }
                        proposals.push(Proposal {
                            parent_idx: bi,
                            tok,
                            text: next_text,
                            log_prob: beam.log_prob + lp,
                            cursor: next_cur,
                        });
                    }
                }
            }

            // Rescue beam starvation (e.g., 36k bilingual vocab where valid Japanese continuation token
            // fell just outside top_64 after a stutter was blocked): scan top_512 once before giving up!
            if proposals.is_empty() && finished.is_empty() && top_k < 512 {
                for (bi, beam) in active.iter().enumerate() {
                    let wide_top = top_k_log_probs(self.llama.logits_slice(logit_idxs[bi])?, 512);
                    for (tok, lp) in wide_top.into_iter().skip(top_k) {
                        if self.llama.is_stop_token(tok) {
                            if let Some(item) = finish(beam, lp, self.llama.is_eog(tok)) {
                                finished.push(item);
                            }
                            continue;
                        }
                        let piece = self.llama.token_piece(tok);
                        if piece.is_empty() {
                            continue;
                        }
                        let next_cur =
                            aligner.advance(&rchars, &beam.cursor, piece, inline_max_typos);
                        if !next_cur.is_alive() {
                            continue;
                        }
                        let mut next_text = beam.text.clone();
                        next_text.push_str(piece);
                        if seen_texts.insert(next_text.clone()) {
                            proposals.push(Proposal {
                                parent_idx: bi,
                                tok,
                                text: next_text,
                                log_prob: beam.log_prob + lp,
                                cursor: next_cur,
                            });
                            if proposals.len() >= beam_w * 2 {
                                break;
                            }
                        }
                    }
                }
            }

            proposals.sort_by(|a, b| {
                let sa = a.log_prob - a.cursor.min_penalty();
                let sb = b.log_prob - b.cursor.min_penalty();
                sb.total_cmp(&sa)
            });
            proposals.truncate(beam_w);
            // Dynamic Beam Pruning: drop hopelessly behind beams (> prune_margin nats behind top active beam)
            // to cut CPU FLOPs on confident words with minimal accuracy impact!
            if proposals.len() > 1 {
                let best_active = proposals[0].log_prob - proposals[0].cursor.min_penalty();
                proposals.retain(|p| (p.log_prob - p.cursor.min_penalty()) >= best_active - prune_margin);
            }
            if proposals.is_empty() {
                if let Some(pool) = pool.filter(|_| !self.llama.is_aborted()) {
                    record_beam_evidence(pool, &finished, &eos_log_probs, rlen);
                }
                break;
            }
            // Early exit if we already have >= 2 finished candidates and even the best active beam
            // is > 4.5 nats worse than the best finished hypothesis.
            if finished.len() >= 2 {
                let best_fin = finished
                    .iter()
                    .map(|c| c.score)
                    .fold(f32::NEG_INFINITY, f32::max);
                let best_act = proposals[0].log_prob - proposals[0].cursor.min_penalty();
                if best_act < best_fin - 4.5 {
                    break;
                }
            }

            let next_bank = if use_two_banks { 1 - cur_bank } else { 0 };
            let next_base_seq = (1 + next_bank * beam_w) as i32;
            let mut next_active: Vec<Beam> = Vec::with_capacity(proposals.len());
            step_items.clear();

            if use_two_banks {
                // Clear next bank sequences cleanly before copying from current bank
                for bi in 0..beam_w {
                    self.llama.rm_seq(next_base_seq + bi as i32, -1, -1);
                }
                for (bi, prop) in proposals.into_iter().enumerate() {
                    let parent = &active[prop.parent_idx];
                    let dst_seq = next_base_seq + bi as i32;
                    self.llama.cp_seq(parent.seq_id, dst_seq, 0, parent.pos);
                    step_items.push((dst_seq, prop.tok, parent.pos));
                    next_active.push(Beam {
                        seq_id: dst_seq,
                        pos: parent.pos + 1,
                        text: prop.text,
                        log_prob: prop.log_prob,
                        cursor: prop.cursor,
                    });
                }
                cur_bank = next_bank;
            } else {
                // Single-bank fallback when n_seq_max is tight: only extend top beam in-place
                let prop = proposals.into_iter().next().unwrap();
                let parent = &active[prop.parent_idx];
                step_items.push((parent.seq_id, prop.tok, parent.pos));
                next_active.push(Beam {
                    seq_id: parent.seq_id,
                    pos: parent.pos + 1,
                    text: prop.text,
                    log_prob: prop.log_prob,
                    cursor: prop.cursor,
                });
            }
            active = next_active;
        }

        // Only the original reading can use a complete alignment without EOS.
        if base_edit_kind == EditKind::Exact {
            for beam in active {
                if let Some((0, pen)) = beam.cursor.complete_penalty(rlen) {
                    finished.push(CandidateItem {
                        text: beam.text,
                        source: "cursor_beam".into(),
                        score: beam.log_prob - pen - 0.5,
                        edit_kind: EditKind::Exact,
                        reading_verified: true,
                    });
                }
            }
        }

        self.llama.keep_only_seq(0);
        Ok((finished, blocked))
    }

    /// Strategy A: Pure-Rust Apache-2.0 SudachiDict+Typo Lattice N-best + Causal LM KV-cached scoring!
    fn convert_neural_lattice(
        &mut self,
        norm: &str,
        req: &ConvertRequest,
    ) -> Result<(Vec<CandidateItem>, usize), String> {
        let personal = self.lexical.personal();
        let builder = LatticeBuilder::new(&self.lexical.lexicon, Some(&personal));
        let paths = builder.generate_nbest(norm, self.config.lattice_nbest, req.allow_typos);
        if paths.is_empty() {
            return Ok((Vec::new(), 0));
        }

        let prompt = self.format_prompt(&req.left_context, norm);
        let prefix = self.llama.tokenize_prompt_str(&prompt)?;
        let mut suffixes: Vec<Vec<i32>> = Vec::with_capacity(paths.len());
        for p in &paths {
            let toks = self.llama.tokenize(&p.surface, false, false)?;
            suffixes.push(toks);
        }

        let include_stop = self.config.prompt_format == PromptFormat::ZenzV3;
        let lm_scores = match self
            .llama
            .score_suffixes_against_prefix(&prefix, &suffixes, include_stop)
        {
            Ok(s) => s,
            Err(_) => {
                // Deadline aborted cleanly: fall back to pure lattice order without failing request
                return Ok((
                    paths
                        .into_iter()
                        .enumerate()
                        .map(|(i, p)| CandidateItem {
                            text: p.surface,
                            source: "lexicon_lattice_timeout".into(),
                            score: -(i as f32),
                            edit_kind: p.edit_kind,
                            reading_verified: true,
                        })
                        .collect(),
                    0,
                ));
            }
        };

        let min_lcost = paths.iter().map(|p| p.lattice_cost).min().unwrap_or(0);
        let mut out: Vec<CandidateItem> = Vec::with_capacity(paths.len());
        for (i, p) in paths.into_iter().enumerate() {
            let delta_cost = (p.lattice_cost - min_lcost).max(0) as f32;
            let combined =
                lm_scores[i] - self.config.lattice_cost_weight * delta_cost - p.typo_penalty;
            out.push(CandidateItem {
                text: p.surface,
                source: "neural_lattice".into(),
                score: combined,
                edit_kind: p.edit_kind,
                reading_verified: true,
            });
        }
        out.sort_by(|a, b| b.score.total_cmp(&a.score));
        Ok((out, 0))
    }

    /// Strategy H: Fast Greedy/Draft Generation + Typo-Tolerant Reading Aligner + Neural Lattice Fallback!
    fn convert_hybrid_align_beam(
        &mut self,
        norm: &str,
        req: &ConvertRequest,
    ) -> Result<(Vec<CandidateItem>, usize), String> {
        let mut blocked = 0usize;
        let mut verified_drafts: Vec<CandidateItem> = Vec::new();

        // 1. Fast greedy draft on exact reading
        let (raw_exact, _) = self.convert_raw_greedy(norm, req)?;
        if let Some(first) = raw_exact.into_iter().next() {
            if first.source == "raw_greedy" {
                let personal = self.lexical.personal();
                let aligner = ReadingAligner::new(&self.lexical.kanji, Some(&personal));
                let rep =
                    aligner.verify_surface(norm, &first.text, if req.allow_typos { 1 } else { 0 });
                if rep.complete {
                    verified_drafts.push(CandidateItem {
                        text: first.text,
                        source: "hybrid_verified_draft".into(),
                        score: first.score - rep.penalty,
                        edit_kind: if rep.typo_edits > 0 {
                            EditKind::CommonSlip
                        } else {
                            EditKind::Exact
                        },
                        reading_verified: true,
                    });
                } else {
                    blocked += 1;
                }
            }
        }

        // 2. If controlled typo hypothesis exists, draft & score it too (comparing LM log-prob vs typo penalty)
        if req.allow_typos && !self.llama.is_aborted() {
            let variants = expand_typo_variants(norm, &self.lexical.lexicon);
            if let Some((vread, kind, pen)) = variants.into_iter().next() {
                let mut vreq = req.clone();
                vreq.reading = vread.clone();
                if let Ok((vraw, _)) = self.convert_raw_greedy(&vread, &vreq) {
                    if let Some(first) = vraw.into_iter().next() {
                        if first.source == "raw_greedy" {
                            let personal = self.lexical.personal();
                            let aligner = ReadingAligner::new(&self.lexical.kanji, Some(&personal));
                            let rep = aligner.verify_surface(&vread, &first.text, 0);
                            if rep.complete {
                                let mut bonus = if verified_drafts
                                    .first()
                                    .is_some_and(|e| {
                                        e.text == norm
                                            || e.text.chars().all(|c| {
                                                ('\u{3040}'..='\u{30ff}').contains(&c)
                                            })
                                    }) {
                                    1.8
                                } else {
                                    0.4
                                };
                                if let Some(exact_cand) = verified_drafts.first() {
                                    if exact_cand.text != first.text {
                                        if let Some(d) = self.compare_naturalness_delta(
                                            &req.left_context,
                                            &exact_cand.text,
                                            &first.text,
                                        ) {
                                            bonus += (d * 0.6).clamp(-2.5, 4.0);
                                        }
                                        let base = exact_cand.score;
                                        verified_drafts.push(CandidateItem {
                                            text: first.text,
                                            source: "hybrid_typo_draft".into(),
                                            score: base + bonus - (pen * 0.45),
                                            edit_kind: kind,
                                            reading_verified: true,
                                        });
                                    }
                                } else {
                                    verified_drafts.push(CandidateItem {
                                        text: first.text,
                                        source: "hybrid_typo_draft".into(),
                                        score: first.score - (pen * 0.45),
                                        edit_kind: kind,
                                        reading_verified: true,
                                    });
                                }
                            } else {
                                blocked += 1;
                            }
                        }
                    }
                }
            }
        }

        // 3. If draft was blocked (hallucination caught!), invoke Strategy A Neural Lattice rescue!
        if verified_drafts.is_empty() {
            let (rescued, _) = self.convert_neural_lattice(norm, req)?;
            return Ok((rescued, blocked));
        }

        verified_drafts.sort_by(|a, b| b.score.total_cmp(&a.score));
        self.append_lattice_tail(norm, req.allow_typos, req.max_candidates, &mut verified_drafts);
        Ok((verified_drafts, blocked))
    }

    /// Evaluates whether newly committed `right_context` reveals that the immediately preceding
    /// committed surface (`prev_committed`) was a homophone/context error compared to one of its
    /// verified alternatives (`prev_alternatives`).
    ///
    /// Scores `{before_prev}{candidate}{right_context}` in a single KV-shared batch using the
    /// Stage-2 Japanese LM (`llm-jp-3`) when available (falling back to the primary model), and
    /// returns `Some(RetroactiveFix)` only when an alternative beats `prev_committed` by at least
    /// `min_margin` nats.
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
        // Build clean distinct candidate list starting with `old_s` at index 0
        let mut cands: Vec<String> = Vec::with_capacity(9);
        cands.push(old_s.to_string());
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
            // Skip pure katakana/hiragana literal fallbacks unless `old_s` itself is pure kana
            let alt_is_pure_kana = a
                .chars()
                .all(|c| ('\u{3040}'..='\u{30ff}').contains(&c) || c == 'ー');
            let old_has_kanji = old_s.chars().any(crate::reading_cursor::is_kanji);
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

        let before_tail: String = before_prev
            .chars()
            .rev()
            .take(64)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let prompt = if before_tail.is_empty() {
            "日本語の文章：".to_string()
        } else {
            before_tail.clone()
        };

        // Prefer Stage-2 Japanese LM (`llm-jp-3`) if loaded (do not wake idle-unloaded rescorer if absent,
        // fall back to primary model in that case).
        let use_rescorer = self.rescorer.is_some();
        let scores_opt: Option<Vec<f32>> = if use_rescorer {
            let lm = self.rescorer.as_mut()?;
            lm.set_deadline(Duration::from_millis(120));
            let r = (|| -> Option<Vec<f32>> {
                let pref = lm.tokenize(&prompt, true, false).ok()?;
                let mut sufs = Vec::with_capacity(cands.len());
                for c in &cands {
                    let full_tail = format!("{c}{right_s}");
                    let full_str = format!("{prompt}{full_tail}");
                    let ft = lm.tokenize(&full_str, true, false).ok()?;
                    if ft.len() > pref.len() && ft[..pref.len()] == pref[..] {
                        sufs.push(ft[pref.len()..].to_vec());
                    } else {
                        let mut direct = lm.tokenize(&full_tail, false, false).ok()?;
                        if direct.len() > 1 && lm.token_piece(direct[0]) == " " {
                            direct.remove(0);
                        }
                        sufs.push(direct);
                    }
                }
                if sufs.iter().any(|s| s.is_empty()) {
                    return None;
                }
                lm.score_suffixes_against_prefix(&pref, &sufs, false).ok()
            })();
            lm.clear_deadline();
            r
        } else if self.llama.is_kaeru_v2() {
            let reading_kata = crate::typo::to_katakana(prev_reading);
            let z_prompt = if before_tail.is_empty() {
                format!("\u{ee07}{right_s}\u{ee00}{reading_kata}\u{ee01}")
            } else {
                format!("\u{ee02}{before_tail}\u{ee07}{right_s}\u{ee00}{reading_kata}\u{ee01}")
            };
            self.llama.set_deadline(Duration::from_millis(300));
            let r = (|| -> Option<Vec<f32>> {
                let pref = self.llama.tokenize_prompt_str(&z_prompt).ok()?;
                let mut sufs = Vec::with_capacity(cands.len());
                for c in &cands {
                    sufs.push(self.llama.tokenize(c, false, false).ok()?);
                }
                if sufs.iter().any(|s| s.is_empty()) {
                    return None;
                }
                self.llama
                    .score_suffixes_against_prefix(&pref, &sufs, true)
                    .ok()
            })();
            self.llama.clear_deadline();
            r
        } else {
            let z_prompt = match self.config.prompt_format {
                PromptFormat::ZenzV3 => format!("\u{ee02}{prompt}\u{ee01}"),
                PromptFormat::KaeruCoreV1
                | PromptFormat::KaeruCoreV2
                | PromptFormat::KaeruCoreV3
                | PromptFormat::PlainJapaneseLm => prompt.clone(),
            };
            self.llama.set_deadline(Duration::from_millis(120));
            let r = (|| -> Option<Vec<f32>> {
                let pref = self.llama.tokenize_prompt_str(&z_prompt).ok()?;
                let mut sufs = Vec::with_capacity(cands.len());
                for c in &cands {
                    let full_tail = format!("{c}{right_s}");
                    sufs.push(self.llama.tokenize(&full_tail, false, false).ok()?);
                }
                if sufs.iter().any(|s| s.is_empty()) {
                    return None;
                }
                self.llama
                    .score_suffixes_against_prefix(&pref, &sufs, false)
                    .ok()
            })();
            self.llama.clear_deadline();
            r
        };

        let scores = scores_opt?;
        let base_score = scores[0];
        let mut best_idx = 0usize;
        let mut best_score = base_score;
        for (i, &sc) in scores.iter().enumerate().skip(1) {
            if sc > best_score {
                best_score = sc;
                best_idx = i;
            }
        }
        let margin = best_score - base_score;
        if best_idx > 0 && margin >= min_margin {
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

    /// Compares pure Japanese naturalness `score(b) - score(a)` conditioned ONLY on `left_context`
    /// (without conditioning on a potentially misspelled reading).
    fn compare_naturalness_delta(&mut self, left_context: &str, a: &str, b: &str) -> Option<f32> {
        if self.llama.is_aborted() {
            return None;
        }
        let left_tail = Self::sanitize_zenz_left_context(left_context, 48);
        let prompt = match self.config.prompt_format {
            PromptFormat::ZenzV3 => format!("\u{ee02}{left_tail}\u{ee01}"),
            PromptFormat::KaeruCoreV1
            | PromptFormat::KaeruCoreV2
            | PromptFormat::KaeruCoreV3
            | PromptFormat::PlainJapaneseLm => {
                if left_tail.is_empty() {
                    "日本語の自然な文章：".to_string()
                } else {
                    left_tail
                }
            }
        };
        let pref = self.llama.tokenize_prompt_str(&prompt).ok()?;
        let ta = self.llama.tokenize(a, false, false).ok()?;
        let tb = self.llama.tokenize(b, false, false).ok()?;
        if ta.is_empty() || tb.is_empty() {
            return None;
        }
        let scores = self
            .llama
            .score_suffixes_against_prefix(&pref, &[ta.clone(), tb.clone()], false)
            .ok()?;
        let na = scores[0] / (ta.len() as f32).powf(0.85);
        let nb = scores[1] / (tb.len() as f32).powf(0.85);
        Some(nb - na)
    }

    fn append_lattice_tail(
        &self,
        norm: &str,
        allow_typos: bool,
        max_candidates: usize,
        out: &mut Vec<CandidateItem>,
    ) {
        if out.len() >= max_candidates {
            return;
        }
        let base_score = out
            .last()
            .map(|c| c.score - 2.0)
            .unwrap_or(-10.0);

        // Only use unigram exact/tankanji expansion for short single-word homophones (<= 6 chars) or
        // as an emergency fallback when neural beam returned nothing — NEVER pollute multi-word
        // sentences with POS-less garbage like `パソコンガ雨後家内` or `返還昨日ガオモッ便り`!
        let rlen = norm.chars().count();
        // Reserve 2 tail slots for hiragana & katakana literals so users can always fall back to kana.
        let body_cap = max_candidates.saturating_sub(2).max(1);
        let mut t2_kana: Vec<String> = Vec::new();
        let mut t3_proper: Vec<String> = Vec::new();

        if out.is_empty() || rlen <= 6 {
            let mut added = 0usize;
            // Tier 1: Common Kanji words FIRST (so `期待`, `機体`, `気体`, `正`, `清`, `精` appear
            // ahead of obscure surnames like `波志`/`波紫` and stray English entries like `say`!)
            let (t1_kanji, t2, t3) =
                self.ordered_lexicon_homophones(norm, max_candidates.max(64), 12500);
            t2_kana = t2;
            t3_proper = t3;
            for surf in t1_kanji {
                if !out.iter().any(|c| c.text == surf) {
                    out.push(CandidateItem {
                        text: surf,
                        source: "lexicon_exact".into(),
                        score: base_score - (added as f32) * 0.20,
                        edit_kind: EditKind::Exact,
                        reading_verified: true,
                    });
                    added += 1;
                    if out.len() >= body_cap {
                        break;
                    }
                }
            }
            if out.is_empty() {
                let personal = self.lexical.personal();
                let builder = LatticeBuilder::new(&self.lexical.lexicon, Some(&personal));
                let paths = builder.generate_nbest(norm, max_candidates + 4, allow_typos);
                for (i, p) in paths.into_iter().enumerate() {
                    if is_noisy_lexicon_surface(&p.surface, norm) {
                        continue;
                    }
                    if !out.iter().any(|c| c.text == p.surface) {
                        out.push(CandidateItem {
                            text: p.surface,
                            source: "lexicon_lattice".into(),
                            score: base_score - (i as f32) * 0.25 - p.typo_penalty,
                            edit_kind: p.edit_kind,
                            reading_verified: true,
                        });
                        if out.len() >= body_cap {
                            break;
                        }
                    }
                }
            }
        }

        // Tier 2: Exhaustive single-kanji & kyujitai/itaiji (`単漢字` + 旧字体/異体字), frequency-ordered!
        if rlen <= 6 && out.len() < body_cap {
            for tk in self.ordered_tankanji_candidates(norm, base_score - 5.0) {
                if !out.iter().any(|c| c.text == tk.text) {
                    out.push(tk);
                    if out.len() >= body_cap {
                        break;
                    }
                }
            }
        }

        // Tier 3: Clean kana entries & proper nouns
        for (i, surf) in t2_kana.into_iter().chain(t3_proper).enumerate() {
            if out.len() >= body_cap {
                break;
            }
            if !out.iter().any(|c| c.text == surf) {
                out.push(CandidateItem {
                    text: surf,
                    source: "lexicon_exact".into(),
                    score: base_score - 8.0 - (i as f32) * 0.1,
                    edit_kind: EditKind::Exact,
                    reading_verified: true,
                });
            }
        }

        // Always offer clean hiragana and katakana literals at the tail
        for lit in [norm.to_string(), to_katakana(norm)] {
            if !lit.is_empty() && !out.iter().any(|c| c.text == lit) && out.len() < max_candidates {
                out.push(CandidateItem {
                    text: lit,
                    source: "literal".into(),
                    score: base_score - 12.0,
                    edit_kind: EditKind::Exact,
                    reading_verified: true,
                });
            }
        }
    }
}

#[derive(Debug)]
pub struct Completion {
    pub text: String,
    pub mean_log_prob: f32,
}

fn promote_shared_word(words: &mut Vec<CandidateItem>, surface: String) -> bool {
    let mut hits = words.iter().filter(|c| {
        c.source == "graph_predict" && c.text.starts_with(&surface)
    });
    if surface.chars().count() < 2 || hits.nth(1).is_none() {
        return false;
    }
    let len = words.len();
    let mut top = words[0].clone();
    top.text = surface;
    words.retain(|c| c.text != top.text);
    words.insert(0, top);
    words.truncate(len);
    true
}

impl<L: LexiconProvider> LexicalPredictor<L> {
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

    /// Copy only if a lookup is still using the previous snapshot.
    pub fn personal_mut(&self) -> impl DerefMut<Target = PersonalIndex> + '_ {
        PersonalUpdate(
            self.personal
                .lock()
                .expect("personal update panicked; restart the engine before reading history"),
        )
    }

    /// Extracts recent Japanese content words (Kanji / Katakana / Katakana+Kanji compounds)
    /// from `left_context` whose reading can begin with `prefix_hira`.
    /// Example: `left_context = "ライブ変換はまだ微妙..."`, `prefix_hira = "へ"` -> `["変換"]`.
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

        // Collect contiguous Kanji runs, Katakana runs, and Katakana+Kanji compounds (recent first)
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
                // Also capture Katakana+Kanji compound (e.g. `ライブ変換`) AND the Kanji suffix (`変換`)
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
            if k == 0 {
                return false;
            }
            // Either reading starts with full prefix (`へん` starts with `へ`),
            // or prefix starts with first char's reading (`へんか` starts with `へん` for `変` in `変換`)
            rc[..k] == pchars[..k]
        };

        let mut matches: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        // Walk from most recent words backwards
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
                // Check multi-char compound readings first, then single-kanji readings of first char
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
                    // Verify first kanji reading matches prefix start, and if prefix is longer than
                    // first kanji reading, verify the second kanji reading matches the remainder!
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

    /// Collect and rank by prior, including local context and history, without model scoring.
    pub fn predict(&self, req: &PredictRequest) -> PredictResult {
        let start = Instant::now();
        let mut result = self.collect(req);
        let words = &mut result.candidates;
        // If related compounds agree on a complete word, offer it before guessing the suffix.
        if words.first().is_some_and(|c| c.source == "graph_predict")
            && req.prefix_reading.chars().count() >= 3
        {
            let reading = normalize_hiragana(&req.prefix_reading);
            for entry in self.lexicon.exact_lookup(&reading, 32) {
                if promote_shared_word(words, entry.surface) {
                    break;
                }
            }
        }
        result.elapsed_us = start.elapsed().as_micros() as u64;
        result
    }

    fn collect(&self, req: &PredictRequest) -> PredictResult {
        fn add(pool: &mut Vec<CandidateItem>, text: String, source: &str, score: f32) {
            // Earlier sources own duplicates, in particular a context bigram before history.
            if !pool.iter().any(|item| item.text == text) {
                pool.push(CandidateItem {
                    text,
                    source: source.into(),
                    score,
                    edit_kind: EditKind::Exact,
                    reading_verified: true,
                });
            }
        }

        let t0 = Instant::now();
        let personal = self.personal();
        let prefix_hira = normalize_hiragana(&req.prefix_reading);
        let limit = req.limit.clamp(1, 16);
        let mut pool = Vec::new();

        // 0. Instant <0.1ms Personal Bigram (2-word chain) predictions conditioned on left_context!
        if !req.private && !prefix_hira.is_empty() && !req.left_context.is_empty() {
            for hit in personal.bigram_predictions(&req.left_context, &prefix_hira, limit) {
                add(&mut pool, hit.surface, hit.source, hit.boost);
            }
        }

        // 1. Instant <0.5ms PersonalIndex prefix predictions (user dict + persistent history.json)
        if !req.private && !prefix_hira.is_empty() {
            for hit in personal.prefix_predictions(&prefix_hira, limit) {
                add(&mut pool, hit.surface, hit.source, hit.boost);
            }
        }

        // 1a. Micro-GraphRAG (<0.2ms) context-conditioned entity predictions
        //     (e.g. `ホロライブの` + `ほ` -> `宝鐘マリン`/`星街すいせい`, `ドジャースの` + `お` -> `大谷翔平`)
        if let Some(ref g) = self.graph {
            if !req.left_context.is_empty() && !prefix_hira.is_empty() {
                for (i, (surf, _, gscore)) in g
                    .predict_context_entities(&req.left_context, &prefix_hira, &self.lexicon, 4)
                    .into_iter()
                    .enumerate()
                {
                    let boost = (1.50 + gscore * 0.04 - (i as f32) * 0.08).clamp(1.2, 2.0);
                    add(&mut pool, surf, "graph_predict", boost);
                }
            }
        }

        // 1b. Recent words from `left_context` matching `prefix_hira` directly (e.g. `ライブ変換...` + `へ` -> `変換`)
        if !req.left_context.is_empty() && !prefix_hira.is_empty() {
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
        // 1c. Natural Head + Tail-Prefix Completion (e.g. `このへ` -> `この` + `へ` -> `この変換` / `この変換機能`,
        // `あしたのか` -> `明日の` + `か` -> `明日の会議`!) using left_context + PersonalIndex + VocabTrie!
        if prefix_hira.chars().count() >= 3 && prefix_hira.chars().count() <= 16 {
            let mut splits: Vec<(String, String)> = Vec::new(); // (head_surface, tail_hira)
            const DETERMINERS: &[&str] = &[
                "こんな", "そんな", "あんな", "どんな", "この", "その", "あの", "どの", "また",
                "もう", "まだ", "すぐ",
            ];
            for &det in DETERMINERS {
                if let Some(tail) = prefix_hira.strip_prefix(det) {
                    if !tail.is_empty() {
                        splits.push((det.to_string(), tail.to_string()));
                        break;
                    }
                }
            }
            if splits.is_empty() {
                // Also try short `stem + particle` head (e.g. `あしたのか` -> `明日の` + `か`)
                let pchars: Vec<char> = prefix_hira.chars().collect();
                for cut in (2..pchars.len()).rev() {
                    let prev = pchars[cut - 1];
                    if matches!(prev, 'は' | 'が' | 'を' | 'に' | 'で' | 'と' | 'の' | 'へ' | 'も')
                    {
                        let stem: String = pchars[..cut - 1].iter().collect();
                        let tail: String = pchars[cut..].iter().collect();
                        if !stem.is_empty() && !tail.is_empty() {
                            if let Some(entry) =
                                self.lexicon.exact_lookup(&stem, 1).into_iter().find(|e| {
                                    e.cost <= 9000 && !is_noisy_lexicon_surface(&e.surface, &stem)
                                })
                            {
                                splits.push((format!("{}{prev}", entry.surface), tail));
                                break;
                            }
                        }
                    }
                }
            }

            for (head_surf, tail_hira) in splits {
                // (a) Context vocabulary matching tail (highest priority — e.g. `ライブ変換...` + `このへ` -> `この変換`!)
                if !req.left_context.is_empty() {
                    for (i, w) in self
                        .match_context_words_for_prefix(&req.left_context, &tail_hira)
                        .into_iter()
                        .take(3)
                        .enumerate()
                    {
                        let combined = format!("{head_surf}{w}");
                        add(
                            &mut pool,
                            combined,
                            "context_compound",
                            1.65 - (i as f32) * 0.1,
                        );
                    }
                }
                // (b) PersonalIndex (user_dictionary + persistent history.json) matching tail (e.g. `この変換機能`)
                if !req.private {
                    for hit in personal.prefix_predictions(&tail_hira, 4) {
                        let combined = format!("{head_surf}{}", hit.surface);
                        add(
                            &mut pool,
                            combined,
                            "personal_compound",
                            (hit.boost * 0.7).clamp(0.8, 1.55),
                        );
                    }
                }
                // (c) Clean top VocabTrie prefix completions for tail (when tail >= 2 chars or pool still small)
                if tail_hira.chars().count() >= 2 || pool.len() < 3 {
                    for entry in self.lexicon.prefix_lookup(&tail_hira, 4) {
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

        // 2. Contextual polite/phrase/compound forward completions for everyday Japanese
        const COMMON_PHRASES: &[(&str, &str)] = &[
            ("こんにちは", "こんにちは"),
            ("こんばんは", "こんばんは"),
            ("おはようございます", "おはようございます"),
            ("おはよう", "おはよう"),
            ("おやすみなさい", "おやすみなさい"),
            ("よろしくおねがいします", "よろしくお願いします"),
            ("よろしくおねがいいたします", "よろしくお願いいたします"),
            ("よろしく", "よろしく"),
            ("ありがとうございます", "ありがとうございます"),
            ("ありがとうございました", "ありがとうございました"),
            ("ありがとう", "ありがとう"),
            ("すみません", "すみません"),
            ("ごめんなさい", "ごめんなさい"),
            ("おつかれさまです", "お疲れ様です"),
            ("おつかれさまでした", "お疲れ様でした"),
            ("おつかれさま", "お疲れ様"),
            ("おせわになっております", "お世話になっております"),
            ("おせわになります", "お世話になります"),
            ("おまたせしました", "お待たせしました"),
            ("ごかくにんください", "ご確認ください"),
            ("ごかくにんのほど", "ご確認のほど"),
            ("ごかくにんおねがいします", "ご確認お願いします"),
            ("ごれんらくありがとうございます", "ご連絡ありがとうございます"),
            ("ごれんらくください", "ご連絡ください"),
            ("ごらんください", "ご覧ください"),
            ("ごらんいただけますか", "ご覧いただけますか"),
            ("ごきょうりょくありがとうございます", "ご協力ありがとうございます"),
            ("もうしわけありません", "申し訳ありません"),
            ("もうしわけございません", "申し訳ございません"),
            ("きょうしゅくですが", "恐縮ですが"),
            ("おねがいします", "お願いします"),
            ("おねがいいたします", "お願いいたします"),
            ("りょうかいです", "了解です"),
            ("りょうかいしました", "了解しました"),
            ("しょうちしました", "承知しました"),
            ("かしこまりました", "かしこまりました"),
            ("だいじょうぶです", "大丈夫です"),
            ("だいじょうぶですか", "大丈夫ですか"),
            ("もんだいないです", "問題ないです"),
            ("もんだいありません", "問題ありません"),
            ("かくにんします", "確認します"),
            ("かくにんしました", "確認しました"),
            ("かくにんちゅう", "確認中"),
            ("かんりょうしました", "完了しました"),
            ("かんりょうします", "完了します"),
            ("ちょうさします", "調査します"),
            ("ちょうさちゅう", "調査中"),
            ("たいおうします", "対応します"),
            ("たいおうちゅう", "対応中"),
            ("しゅうせいしました", "修正しました"),
            ("たすかります", "助かります"),
            ("たすかっています", "助かっています"),
            ("よていどおり", "予定通り"),
            ("ひきつづきよろしくおねがいします", "引き続きよろしくお願いします"),
            ("にほんご", "日本語"),
            ("にほんじん", "日本人"),
            ("にほんばし", "日本橋"),
            ("がっこうせいかつ", "学校生活"),
            ("がっこうきょういく", "学校教育"),
            ("ぷろぐらみんぐ", "プログラミング"),
            ("ぷろぐらむ", "プログラム"),
            ("ぷろじぇくと", "プロジェクト"),
            ("ぷるりくえすと", "プルリクエスト"),
            ("えんじにあ", "エンジニア"),
            ("ぱそこん", "パソコン"),
            ("すまーとふぉん", "スマートフォン"),
            ("みーてぃんぐ", "ミーティング"),
            ("すけじゅーる", "スケジュール"),
            ("どきゅめんと", "ドキュメント"),
            ("あぷりけーしょん", "アプリケーション"),
            ("いんたーねっと", "インターネット"),
            ("でーたべーす", "データベース"),
            ("せきゅりてぃ", "セキュリティ"),
            ("ぱふぉーまんす", "パフォーマンス"),
            ("きょうはありがとうございます", "今日はありがとうございます"),
            ("きょうはいいてんき", "今日はいい天気"),
            ("あしたもよろしくおねがいします", "明日もよろしくお願いします"),
        ];
        if !prefix_hira.is_empty() {
            for &(r, s) in COMMON_PHRASES {
                if r.starts_with(&prefix_hira) {
                    // Slightly prioritize exact/near-length phrases while still keeping full greetings high
                    let extra_chars = r.chars().count().saturating_sub(prefix_hira.chars().count());
                    let boost = 1.15 - (extra_chars as f32) * 0.025;
                    add(&mut pool, s.into(), "phrase_prefix", boost);
                }
            }
        }

        // 3. Instant <0.5ms VocabTrie prefix completions (Apache-2.0 SudachiDict)
        let is_pure_katakana = |s: &str| {
            !s.is_empty()
                && s.chars()
                    .all(|c| ('\u{30A1}'..='\u{30F6}').contains(&c) || c == 'ー')
        };
        let ends_with_clause_particle = prefix_hira.chars().count() >= 3
            && prefix_hira
                .chars()
                .last()
                .is_some_and(|c| matches!(c, 'は' | 'が' | 'を' | 'に' | 'で' | 'と' | 'も' | 'へ'));

        // If typing a short clause ending with a particle (e.g. `きょうは`, `あしたは`), add clean
        // stem + particle conversion (`今日は`) via exact lookup (never multi-word unigram garbage!).
        if ends_with_clause_particle && prefix_hira.chars().count() <= 10 {
            let mut chars = prefix_hira.chars();
            if let Some(part) = chars.next_back() {
                let stem: String = chars.collect();
                for (i, entry) in self.lexicon.exact_lookup(&stem, 2).into_iter().enumerate() {
                    if entry.cost <= 10000 && !is_noisy_lexicon_surface(&entry.surface, &stem) {
                        let surf = format!("{}{part}", entry.surface);
                        add(
                            &mut pool,
                            surf,
                            "lexicon_bunsetsu",
                            0.45 - (i as f32) * 0.35,
                        );
                    }
                }
            }
        }

        if !prefix_hira.is_empty() {
            let raw_entries = self.lexicon.prefix_lookup(&prefix_hira, limit * 4);
            // Track readings that already have a non-katakana (Kanji/Hiragana) form
            let mut readings_with_native: HashSet<String> = HashSet::new();
            for e in &raw_entries {
                if !is_pure_katakana(&e.surface) && !is_mixed_kata_hira_artifact(&e.surface) {
                    readings_with_native.insert(e.reading.clone());
                }
            }
            for entry in raw_entries {
                if is_mixed_kata_hira_artifact(&entry.surface)
                    || is_noisy_lexicon_surface(&entry.surface, &entry.reading)
                {
                    continue;
                }
                let mut prior = -(entry.cost as f32) * 0.00025;
                if is_pure_katakana(&entry.surface)
                    && (readings_with_native.contains(&entry.reading)
                        || entry.surface.chars().count() <= 4)
                {
                    // Demote katakana duplicates like `ニホン` / `ヨロシク` below Kanji/Hiragana (`日本` / `よろしく`)
                    // while keeping genuine katakana loanwords (`プログラム`, `プログラミング`) high!
                    if !entry.reading.contains('ー')
                        && !entry
                            .reading
                            .chars()
                            .any(|c| matches!(c, 'ぱ' | 'ぴ' | 'ぷ' | 'ぺ' | 'ぽ' | 'ゔ'))
                    {
                        prior -= 1.35;
                    }
                }
                if ends_with_clause_particle
                    && entry.reading.chars().count() > prefix_hira.chars().count()
                {
                    // Unrelated longer word crossing a particle boundary (e.g. `きょうは` -> `強迫`)
                    prior -= 0.9;
                }
                add(&mut pool, entry.surface, "lexicon_prefix", prior);
            }
        }

        // Both paths use the same bounded pool and stable order for ties.
        pool.sort_by(|a, b| b.score.total_cmp(&a.score));
        pool.truncate(limit.min(8));

        PredictResult {
            candidates: pool,
            elapsed_us: t0.elapsed().as_micros() as u64,
        }
    }
}

impl<L: LexiconProvider> ConversionEngine<L> {
    /// Rank the lexical pool with the shared model after typing pauses.
    pub fn predict(&mut self, req: &PredictRequest) -> Result<PredictResult, String> {
        let t0 = Instant::now();
        self.llama.check_job()?;
        let mut result = self.lexical.collect(req);
        let pool = &mut result.candidates;
        let budget = Duration::from_millis(req.budget_ms.max(10) as u64);
        self.llama.set_deadline(budget);

        if !pool.is_empty() && !req.left_context.is_empty() && !self.llama.is_aborted() {
            let lm_prompt = match self.config.prompt_format {
                PromptFormat::ZenzV3 => {
                    // Use zenz left-context + prefix reading or plain context continuation
                    let left_tail: String = req
                        .left_context
                        .chars()
                        .rev()
                        .take(48)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect();
                    format!("\u{ee02}{left_tail}\u{ee01}")
                }
                PromptFormat::KaeruCoreV1
                | PromptFormat::KaeruCoreV2
                | PromptFormat::KaeruCoreV3
                | PromptFormat::PlainJapaneseLm => {
                    let left_tail: String = req
                        .left_context
                        .chars()
                        .rev()
                        .take(48)
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                        .collect();
                    if left_tail.is_empty() {
                        "日本語の自然な文章：".to_string()
                    } else {
                        left_tail
                    }
                }
            };
            if let Ok(pref_toks) = self.llama.tokenize_prompt_str(&lm_prompt) {
                let mut sufs: Vec<Vec<i32>> = Vec::with_capacity(pool.len());
                for candidate in pool.iter() {
                    sufs.push(
                        self.llama
                            .tokenize(&candidate.text, false, false)
                            .unwrap_or_default(),
                    );
                }
                if let Ok(lm_scores) = self
                    .llama
                    .score_suffixes_against_prefix(&pref_toks, &sufs, false)
                {
                    for (i, candidate) in pool.iter_mut().enumerate() {
                        let tlen = sufs[i].len().max(1) as f32;
                        candidate.score += lm_scores[i] / tlen.powf(0.75);
                    }
                    pool.sort_by(|a, b| b.score.total_cmp(&a.score));
                }
            }
        }

        self.llama.clear_deadline();
        self.llama.check_job()?;
        result.elapsed_us = t0.elapsed().as_micros() as u64;
        Ok(result)
    }

    /// True Neural Forward Continuation Prediction (先の文字・文節予測) using the loaded
    /// Japanese Causal LM (`llm-jp-3` rescorer when available).
    /// Runs after the full conversion has been handed off to Space.
    pub fn predict_continuations(
        &mut self,
        left_context: &str,
        converted_prefix: &str,
        max_items: usize,
        budget_ms: u32,
    ) -> Vec<Completion> {
        // Use Stage-2 rescorer if loaded; or reuse the primary Kaeru model directly!
        let use_primary = self.rescorer.is_none()
            && (self.config.prompt_format == PromptFormat::KaeruCoreV1
                || self.llama.is_kaeru_v2()
                || self.llama.has_v2_pua_tags());
        let lm = if let Some(r) = self.rescorer.as_mut() {
            r
        } else if use_primary {
            &mut self.llama
        } else {
            return Vec::new();
        };
        if converted_prefix.is_empty() || max_items == 0 {
            return Vec::new();
        }
        let left_tail: String = left_context
            .chars()
            .rev()
            .take(64)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let prompt = if left_tail.is_empty() {
            converted_prefix.to_string()
        } else {
            format!("{left_tail}\n{converted_prefix}")
        };
        lm.set_deadline(Duration::from_millis(budget_ms.clamp(15, 250) as u64));
        let result = (|| -> Result<Vec<Completion>, String> {
            let pref = lm.tokenize(&prompt, true, false)?;
            if pref.is_empty() || pref.len() + 12 >= lm.n_ctx() as usize {
                return Ok(Vec::new());
            }
            let (source, first_idx) = lm.auxiliary_prefix(&pref)?;
            let pref_len = pref.len() as i32;
            let top = top_k_log_probs(lm.logits_slice(first_idx)?, 12);

            let is_clean_piece = |s: &str| -> bool {
                !s.is_empty()
                    && !s.chars().any(|c| {
                        c.is_control()
                            || c.is_whitespace()
                            || (c as u32) >= 0x1F000
                            || matches!(c, '「' | '」' | '（' | '）' | '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\'')
                    })
            };
            let is_boundary_char = |c: char| -> bool {
                matches!(c, '。' | '、' | '！' | '？' | '!' | '?' | '\n')
            };

            let mut seeds: Vec<(i32, f32, String)> = Vec::new();
            for (tok, lp) in top {
                if lp < -4.5 || lm.is_stop_token(tok) {
                    continue;
                }
                let piece = lm.token_piece(tok).trim_start_matches(' ');
                if !is_clean_piece(piece) || piece.chars().all(is_boundary_char) {
                    continue;
                }
                if !seeds.iter().any(|(_, _, p)| p == piece) {
                    seeds.push((tok, lp, piece.to_string()));
                    if seeds.len() >= max_items.min(3) {
                        break;
                    }
                }
            }

            let mut out: Vec<Completion> = Vec::new();
            let mut seen: HashSet<String> = HashSet::new();
            for (bi, (first_tok, first_lp, first_piece)) in seeds.into_iter().enumerate() {
                if lm.is_aborted() {
                    break;
                }
                let seq_id = (bi + 1) as i32;
                lm.rm_seq(seq_id, -1, -1);
                lm.cp_seq(source, seq_id, 0, pref_len);
                let mut cont = first_piece;
                let mut sum_lp = first_lp;
                let mut n_tok = 1;
                let mut cur_tok = first_tok;

                for pos in pref_len..(pref_len + 4) {
                    if lm.is_aborted()
                        || cont.chars().count() >= 6
                        || cont.chars().any(is_boundary_char)
                    {
                        break;
                    }
                    let Ok(idxs) = lm.decode_step_multi(&[(seq_id, cur_tok, pos)]) else {
                        break;
                    };
                    let Ok(logits) = lm.logits_slice(idxs[0]) else {
                        break;
                    };
                    let next_top = top_k_log_probs(logits, 2);
                    let Some(&(ntok, nlp)) = next_top.first() else {
                        break;
                    };
                    if nlp < -3.2 || lm.is_stop_token(ntok) {
                        break;
                    }
                    let piece = lm.token_piece(ntok);
                    if piece.is_empty() || !is_clean_piece(piece) {
                        break;
                    }
                    // Stop cleanly before trailing sentence punctuation
                    let trimmed: String = piece.chars().take_while(|&c| !is_boundary_char(c)).collect();
                    if trimmed.is_empty() {
                        break;
                    }
                    cont.push_str(&trimmed);
                    sum_lp += nlp;
                    n_tok += 1;
                    if trimmed.len() < piece.len() {
                        break;
                    }
                    cur_tok = ntok;
                }

                let trimmed_cont = cont.trim();
                if !trimmed_cont.is_empty() {
                    let full = format!("{converted_prefix}{trimmed_cont}");
                    if full.chars().count() <= 256 && seen.insert(full.clone()) {
                        out.push(Completion {
                            text: full,
                            mean_log_prob: sum_lp / n_tok as f32,
                        });
                    }
                }
            }
            lm.keep_only_seq(0);
            Ok(out)
        })();
        lm.clear_deadline();
        result.unwrap_or_default()
    }

    /// Context-aware neural English word completion using Kaeru v2's native `\u{ee0a}` tag
    /// (~10–15 ms on CPU / ~5 ms on Metal). Validated against the loaded English lexicon or
    /// user dictionary so it upgrades static-frequency guesses (`I am not huma` -> `human`,
    /// `git com` -> `commit`, `Please let me kn` -> `know`) without inventing non-words.
    pub fn predict_english_neural(
        &mut self,
        left_context: &str,
        prefix: &str,
        user_dict_words: &[&str],
        budget_ms: u32,
    ) -> Option<String> {
        if !self.llama.has_v2_pua_tags() {
            return None;
        }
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

        let prompt = Self::format_v2_pua_prompt(left_context, trimmed, Some('\u{ee0a}'), false, 64, 32);
        self.llama
            .set_deadline(Duration::from_millis(budget_ms.clamp(20, 150) as u64));
        let raw_opt = (|| -> Option<(String, f32)> {
            let pref = self.tokenize_prompt(&prompt).ok()?;
            let mut idx = self.llama.eval_prefix_cached(&pref).ok()?;
            let mut out = String::new();
            let mut sum_lp = 0.0f32;
            let mut n_tok = 0usize;
            for pos in (pref.len() as i32..).take(6) {
                if self.llama.is_aborted() {
                    break;
                }
                let top = top_k_log_probs(self.llama.logits_slice(idx).ok()?, 1);
                let &(tok, lp) = top.first()?;
                if self.llama.is_stop_token(tok) {
                    break;
                }
                let piece = self.llama.token_piece(tok);
                if piece.contains('\n') {
                    break;
                }
                // Stop once we have finished the first word
                if !out.is_empty() && piece.starts_with(char::is_whitespace) {
                    break;
                }
                out.push_str(piece);
                sum_lp += lp;
                n_tok += 1;
                if out.trim_start().contains(char::is_whitespace) {
                    break;
                }
                idx = self.llama.decode_step_multi(&[(0, tok, pos)]).ok()?[0];
            }
            if n_tok == 0 {
                return None;
            }
            Some((out, sum_lp / n_tok as f32))
        })();
        self.llama.clear_deadline();

        let (raw, avg_lp) = raw_opt?;
        if avg_lp < -1.25 {
            return None;
        }
        let first_word = raw
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_matches(|c: char| !c.is_ascii_alphabetic());
        if first_word.len() <= trimmed.len()
            || !first_word.bytes().all(|b| b.is_ascii_alphabetic())
        {
            return None;
        }
        let low_pfx = trimmed.to_ascii_lowercase();
        let low_cand = first_word.to_ascii_lowercase();
        if !low_cand.starts_with(&low_pfx) {
            return None;
        }
        let in_lexicon = self
            .lexical
            .english
            .as_ref()
            .is_some_and(|e| e.contains_exact(&low_cand));
        let in_user_dict = user_dict_words
            .iter()
            .any(|w| w.eq_ignore_ascii_case(&low_cand));
        if !in_lexicon && !in_user_dict {
            return None;
        }
        Some(crate::apply_word_case(trimmed, &low_cand))
    }

    /// Context-aware neural Japanese prefix prediction using Kaeru v2's native `\u{ee0a}` tag
    /// (`\u{ee0a}\u{ee02}{left}\u{ee00}{KATAKANA}\u{ee01}`, ~12–20 ms). Generates up to `max_items`
    /// natural contextual completions beyond the static trie (e.g. `今日は` + `てん` -> `天気が`,
    /// `よろし` -> `よろしくお願いします`, `ありがとう` + `ござ` -> `ございます。`).
    pub fn predict_japanese_neural(
        &mut self,
        left_context: &str,
        prefix_reading: &str,
        max_items: usize,
        budget_ms: u32,
    ) -> Vec<Completion> {
        if !self.llama.has_v2_pua_tags() || max_items == 0 {
            return Vec::new();
        }
        let norm = normalize_hiragana(prefix_reading);
        let r_chars = norm.chars().count();
        if !(2..=24).contains(&r_chars) {
            return Vec::new();
        }

        let prompt = Self::format_v2_pua_prompt(left_context, &norm, Some('\u{ee0a}'), true, 64, 32);
        self.llama
            .set_deadline(Duration::from_millis(budget_ms.clamp(20, 180) as u64));
        let result = (|| -> Result<Vec<Completion>, String> {
            let pref = self.tokenize_prompt(&prompt)?;
            if pref.is_empty() || pref.len() + 10 >= self.llama.n_ctx() as usize {
                return Ok(Vec::new());
            }
            let (source, first_idx) = self.llama.auxiliary_prefix(&pref)?;
            let pref_len = pref.len() as i32;
            let top = top_k_log_probs(self.llama.logits_slice(first_idx)?, 6);

            let is_clean_piece = |s: &str| -> bool {
                !s.is_empty()
                    && !s.chars().any(|c| {
                        c.is_control()
                            || c.is_whitespace()
                            || (c as u32) >= 0x1F000
                            || matches!(
                                c,
                                '「' | '」' | '『' | '』' | '（' | '）' | '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\''
                            )
                    })
            };
            let has_digit = |s: &str| -> bool {
                s.chars()
                    .any(|c| c.is_ascii_digit() || ('０'..='９').contains(&c))
            };
            let allow_digits = has_digit(left_context) || has_digit(prefix_reading);

            let mut seeds: Vec<(i32, f32, String)> = Vec::new();
            for (tok, lp) in top {
                if lp < -1.65 || self.llama.is_stop_token(tok) {
                    continue;
                }
                let piece = self.llama.token_piece(tok).trim_start_matches(' ');
                if !is_clean_piece(piece)
                    || piece
                        .chars()
                        .all(|c| matches!(c, '。' | '、' | '！' | '？' | '!' | '?'))
                {
                    continue;
                }
                if !seeds.iter().any(|(_, _, p)| p == piece) {
                    seeds.push((tok, lp, piece.to_string()));
                    if seeds.len() >= max_items.min(2) {
                        break;
                    }
                }
            }

            let mut out: Vec<Completion> = Vec::new();
            let mut seen: HashSet<String> = HashSet::new();
            for (bi, (first_tok, first_lp, first_piece)) in seeds.into_iter().enumerate() {
                if self.llama.is_aborted() {
                    break;
                }
                let seq_id = (bi + 1) as i32;
                self.llama.rm_seq(seq_id, -1, -1);
                self.llama.cp_seq(source, seq_id, 0, pref_len);
                let mut text = first_piece;
                let mut cur_tok = first_tok;
                let mut sum_lp = first_lp;
                let mut n_tok = 1usize;

                for pos in pref_len..(pref_len + 6) {
                    if self.llama.is_aborted()
                        || text.chars().count() >= 14
                        || text.ends_with(['。', '！', '？'])
                    {
                        break;
                    }
                    let Ok(idxs) = self.llama.decode_step_multi(&[(seq_id, cur_tok, pos)]) else {
                        break;
                    };
                    let Ok(logits) = self.llama.logits_slice(idxs[0]) else {
                        break;
                    };
                    let next_top = top_k_log_probs(logits, 1);
                    let Some(&(ntok, nlp)) = next_top.first() else {
                        break;
                    };
                    if nlp < -2.2 || self.llama.is_stop_token(ntok) {
                        break;
                    }
                    let piece = self.llama.token_piece(ntok);
                    if !is_clean_piece(piece) {
                        break;
                    }
                    if piece.starts_with('、') {
                        break;
                    }
                    let clean_part: String = piece.chars().take_while(|&c| c != '、').collect();
                    if clean_part.is_empty() {
                        break;
                    }
                    text.push_str(&clean_part);
                    sum_lp += nlp;
                    n_tok += 1;
                    if clean_part.len() < piece.len() {
                        break;
                    }
                    cur_tok = ntok;
                }

                let avg_lp = sum_lp / n_tok as f32;
                let cand = text.trim_matches('、').trim();
                let cand_chars = cand.chars().count();
                if avg_lp >= -1.15
                    && (1..=16).contains(&cand_chars)
                    && cand != norm
                    && (allow_digits || !has_digit(cand))
                    && seen.insert(cand.to_string())
                {
                    out.push(Completion {
                        text: cand.to_string(),
                        mean_log_prob: avg_lp,
                    });
                }
            }
            self.llama.keep_only_seq(0);
            Ok(out)
        })();
        self.llama.clear_deadline();
        result.unwrap_or_default()
    }

    /// Confidence-gated neural Zero-Query next-phrase prediction immediately after a Japanese
    /// commit (e.g. `ご確認よろしく` -> `お願いします。`, `ありがとう` -> `ございます。`,
    /// `今日は天気が` -> `良かったので`). Uses Kaeru v2's causal continuation with strict
    /// confidence and anti-hallucination guards (~15–20 ms, invoked only on a typing pause).
    pub fn predict_zero_query_neural(
        &mut self,
        left_context: &str,
        max_items: usize,
        budget_ms: u32,
    ) -> Vec<String> {
        if max_items == 0 || !crate::personal::can_trigger_zero_query(left_context) {
            return Vec::new();
        }
        let left_tail = Self::sanitize_zenz_left_context(left_context, 48);
        let jp_chars = left_tail
            .chars()
            .filter(|&c| {
                ('\u{3040}'..='\u{30ff}').contains(&c) || ('\u{4e00}'..='\u{9fff}').contains(&c)
            })
            .count();
        if jp_chars < 2 {
            return Vec::new();
        }

        self.llama
            .set_deadline(Duration::from_millis(budget_ms.clamp(20, 180) as u64));
        let result = (|| -> Result<Vec<String>, String> {
            let pref = self.llama.tokenize_prompt_str(&left_tail)?;
            if pref.is_empty() || pref.len() + 10 >= self.llama.n_ctx() as usize {
                return Ok(Vec::new());
            }
            let first_idx = self.llama.eval_prefix_cached(&pref)?;
            let pref_len = pref.len() as i32;
            let top = top_k_log_probs(self.llama.logits_slice(first_idx)?, 6);

            let is_clean_piece = |s: &str| -> bool {
                !s.is_empty()
                    && !s.chars().any(|c| {
                        c.is_control()
                            || c.is_whitespace()
                            || c.is_ascii_digit()
                            || ('０'..='９').contains(&c)
                            || (c as u32) >= 0x1F000
                            || matches!(
                                c,
                                '「' | '」'
                                    | '『'
                                    | '』'
                                    | '（'
                                    | '）'
                                    | '('
                                    | ')'
                                    | '['
                                    | ']'
                                    | '<'
                                    | '>'
                                    | '"'
                                    | '\''
                                    | '/'
                                    | ':'
                            )
                    })
            };

            let mut seeds: Vec<(i32, f32, String)> = Vec::new();
            for (tok, lp) in top {
                if lp < -1.45 || self.llama.is_stop_token(tok) {
                    continue;
                }
                let piece = self.llama.token_piece(tok).trim_start_matches(' ');
                if !is_clean_piece(piece)
                    || piece.starts_with(['、', '。', '！', '？', '!', '?'])
                {
                    continue;
                }
                if !seeds.iter().any(|(_, _, p)| p == piece) {
                    seeds.push((tok, lp, piece.to_string()));
                    if seeds.len() >= max_items.min(2) {
                        break;
                    }
                }
            }

            let mut out: Vec<String> = Vec::new();
            let mut seen: HashSet<String> = HashSet::new();
            for (bi, (first_tok, first_lp, first_piece)) in seeds.into_iter().enumerate() {
                if self.llama.is_aborted() {
                    break;
                }
                let seq_id = (bi + 1) as i32;
                self.llama.rm_seq(seq_id, -1, -1);
                self.llama.cp_seq(0, seq_id, 0, pref_len);
                let mut text = first_piece;
                let mut cur_tok = first_tok;
                let mut sum_lp = first_lp;
                let mut n_tok = 1usize;

                for pos in pref_len..(pref_len + 6) {
                    if self.llama.is_aborted()
                        || text.chars().count() >= 10
                        || text.ends_with(['。', '！', '？'])
                    {
                        break;
                    }
                    let Ok(idxs) = self.llama.decode_step_multi(&[(seq_id, cur_tok, pos)]) else {
                        break;
                    };
                    let Ok(logits) = self.llama.logits_slice(idxs[0]) else {
                        break;
                    };
                    let next_top = top_k_log_probs(logits, 1);
                    let Some(&(ntok, nlp)) = next_top.first() else {
                        break;
                    };
                    if nlp < -2.0 || self.llama.is_stop_token(ntok) {
                        break;
                    }
                    let piece = self.llama.token_piece(ntok);
                    if !is_clean_piece(piece) || piece.starts_with('、') {
                        break;
                    }
                    let clean_part: String = piece.chars().take_while(|&c| c != '、').collect();
                    if clean_part.is_empty() {
                        break;
                    }
                    text.push_str(&clean_part);
                    sum_lp += nlp;
                    n_tok += 1;
                    if clean_part.len() < piece.len() || text.ends_with(['。', '！', '？']) {
                        break;
                    }
                    cur_tok = ntok;
                }

                let avg_lp = sum_lp / n_tok as f32;
                let cand = text.trim_matches('、').trim();
                let cand_chars = cand.chars().count();
                let has_jp = cand.chars().any(|c| {
                    ('\u{3040}'..='\u{30ff}').contains(&c) || ('\u{4e00}'..='\u{9fff}').contains(&c)
                });
                let repeats_left_tail = left_tail.ends_with(cand);
                if avg_lp >= -0.95
                    && has_jp
                    && (2..=12).contains(&cand_chars)
                    && !repeats_left_tail
                    && seen.insert(cand.to_string())
                {
                    out.push(cand.to_string());
                }
            }
            self.llama.keep_only_seq(0);
            Ok(out)
        })();
        self.llama.clear_deadline();
        result.unwrap_or_default()
    }

    /// Experiment 1B: Cursor-Aligned Speculative Lattice Decoding.
    /// Verifies up to `draft_window` tokens from a span-aligned lattice draft in ONE parallel
    /// `llama_process` forward pass per round, re-aligning the remaining draft by reading cursor
    /// position whenever a mismatch occurs. Mathematically equivalent to Reading-Cursor Greedy
    /// while breaking CPU memory-bandwidth decode bottlenecks!
    pub fn convert_speculative_with_spans(
        &mut self,
        left_context: &str,
        reading_raw: &str,
        spans: &[(usize, usize, String)],
        draft_window: usize,
        budget_ms: u32,
    ) -> Result<(String, u64, usize, usize, usize), String> {
        let t0 = Instant::now();
        let norm = normalize_hiragana(reading_raw);
        let rchars: Vec<char> = norm.chars().collect();
        let rlen = rchars.len();
        if rlen == 0 {
            return Ok((String::new(), 0, 0, 0, 0));
        }

        self.llama
            .set_deadline(Duration::from_millis(budget_ms.max(20) as u64));

        let result = (|| -> Result<(String, usize, usize, usize), String> {
            let prompt = self.format_prompt(left_context, &norm);
            let prefix = self.llama.tokenize_prompt_str(&prompt)?;
            let first_idx = self.llama.eval_prefix_cached(&prefix)?;
            let prefix_len = prefix.len() as i32;
            let personal = self.lexical.personal();
            let aligner = ReadingAligner::new(&self.lexical.kanji, Some(&personal));
            let top_k = 24usize;
            let win = draft_window.clamp(1, 24);

            // Helper: pick highest-probability token that survives Reading-Cursor alignment
            // (or None if stop is chosen at complete reading).
            let pick_top1 = |logits: &[f32],
                             cur: &CursorState,
                             llama: &LlamaRuntime|
             -> Option<(i32, CursorState)> {
                let complete = cur.complete_penalty(rlen).is_some();
                let top = top_k_log_probs(logits, top_k);
                let mut best: Option<(i32, f32, CursorState)> = None;
                let mut best_stop_lp = f32::NEG_INFINITY;
                for (tok, lp) in top {
                    if llama.is_stop_token(tok) {
                        if complete && lp > best_stop_lp {
                            best_stop_lp = lp;
                        }
                        continue;
                    }
                    let piece = llama.token_piece(tok);
                    if piece.is_empty() {
                        continue;
                    }
                    let next_cur = aligner.advance(&rchars, cur, piece, 0);
                    if !next_cur.is_alive() {
                        continue;
                    }
                    let sc = lp - next_cur.min_penalty();
                    if best.as_ref().is_none_or(|b| sc > b.1) {
                        best = Some((tok, sc, next_cur));
                    }
                }
                if complete && best.as_ref().is_none_or(|b| best_stop_lp >= b.1) {
                    return None;
                }
                best.map(|(tok, _, nc)| (tok, nc))
            };

            let draft_from_cursor = |cur: &CursorState| -> String {
                // Only propose draft tokens when a clean non-pending frontier matches a span boundary
                let mut best_pos: Option<usize> = None;
                for pt in &cur.points {
                    if pt.pending.is_empty() && best_pos.is_none_or(|bp| pt.pos > bp) {
                        best_pos = Some(pt.pos);
                    }
                }
                let Some(rpos) = best_pos else {
                    return String::new();
                };
                if rpos >= rlen {
                    return String::new();
                }
                let Some(start_idx) = spans.iter().position(|(s, _, _)| *s == rpos) else {
                    return String::new();
                };
                let mut s = String::new();
                for (_, _, surf) in &spans[start_idx..] {
                    s.push_str(surf);
                    if s.chars().count() >= win * 2 {
                        break;
                    }
                }
                s
            };

            let mut cur = CursorState::initial();
            let mut out = String::new();
            let mut forward_calls = 1usize; // prefix prefill
            let mut total_tokens = 0usize;
            let mut accepted_draft_tokens = 0usize;

            let first_pick = pick_top1(self.llama.logits_slice(first_idx)?, &cur, &self.llama);
            let Some((mut pending_tok, mut pending_cur)) = first_pick else {
                return Ok((out, forward_calls, total_tokens, accepted_draft_tokens));
            };

            self.llama.rm_seq(1, -1, -1);
            self.llama.cp_seq(0, 1, 0, prefix_len);
            let mut pos = prefix_len;
            let max_tokens = (rlen * 2 + 8).min(256);

            while total_tokens < max_tokens && !self.llama.is_aborted() {
                // Commit `pending_tok`
                out.push_str(self.llama.token_piece(pending_tok));
                cur = pending_cur;
                total_tokens += 1;

                // Build speculative draft tail aligned to current reading cursor
                let draft_str = draft_from_cursor(&cur);
                let mut draft_toks = if !draft_str.is_empty() {
                    self.llama
                        .tokenize(&draft_str, false, false)
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                let avail_ctx = (self.llama.n_ctx() as usize).saturating_sub(pos as usize + 2);
                draft_toks.truncate(win.min(avail_ctx));

                // Evaluate `pending_tok` + all `draft_toks` in ONE parallel forward!
                let mut batch_items = Vec::with_capacity(1 + draft_toks.len());
                batch_items.push((1, pending_tok, pos));
                for (j, &dt) in draft_toks.iter().enumerate() {
                    batch_items.push((1, dt, pos + 1 + j as i32));
                }
                let idxs = self.llama.decode_step_multi(&batch_items)?;
                forward_calls += 1;

                // Verify draft tokens left-to-right against exact Reading-Cursor top-1
                let mut accepted = 0usize;
                let mut next_pick: Option<(i32, CursorState)> = None;
                for j in 0..=draft_toks.len() {
                    let pick = pick_top1(self.llama.logits_slice(idxs[j])?, &cur, &self.llama);
                    if j < draft_toks.len() {
                        if let Some((tok, nc)) = pick {
                            if tok == draft_toks[j] {
                                out.push_str(self.llama.token_piece(tok));
                                cur = nc;
                                total_tokens += 1;
                                accepted += 1;
                                accepted_draft_tokens += 1;
                                continue;
                            } else {
                                next_pick = Some((tok, nc));
                                break;
                            }
                        } else {
                            next_pick = None;
                            break;
                        }
                    } else {
                        next_pick = pick;
                    }
                }

                // Rewind KV cache for any unaccepted tail draft tokens
                let valid_end = pos + 1 + accepted as i32;
                if accepted < draft_toks.len() {
                    self.llama.rm_seq(1, valid_end, -1);
                }
                pos = valid_end;

                match next_pick {
                    Some((nt, nc)) => {
                        pending_tok = nt;
                        pending_cur = nc;
                    }
                    None => break,
                }
            }

            self.llama.keep_only_seq(0);
            Ok((out, forward_calls, total_tokens, accepted_draft_tokens))
        })();

        self.llama.clear_deadline();
        let (text, forwards, toks, acc) = result?;
        Ok((text, t0.elapsed().as_micros() as u64, forwards, toks, acc))
    }

    /// Converts an uppercase-started mixed ASCII+Japanese string (`AtoB` -> `AとB`, `Cgengo` -> `C言語`,
    /// `Rustwotsukau` -> `Rustを使う`) using `ConversionRouteFsm::decompose_uppercase_mixed_segments`.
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
        let req = ConvertRequest {
            reading: raw.to_string(),
            left_context: left_context.to_string(),
            raw_ascii: raw.to_string(),
            private,
            max_candidates: 4,
            budget_ms: 140,
            allow_typos: false,
        };
        let saved_bw = self.config.beam_width;
        let saved_alpha = self.config.rescore_alpha;
        self.config.beam_width = saved_bw.min(2);
        self.config.rescore_alpha = 0.0;

        let mut running_ctx = left_context.to_string();
        let mut per_seg: Vec<(bool, Vec<String>)> = Vec::with_capacity(segments.len());
        let mut failed = false;
        for (i, seg) in segments.iter().enumerate() {
            match seg {
                crate::route_fsm::MixedSegment::Ascii { raw_span, .. } => {
                    running_ctx.push_str(raw_span);
                    per_seg.push((true, vec![raw_span.clone()]));
                }
                crate::route_fsm::MixedSegment::Japanese { kana, .. } => {
                    let after_ascii = i > 0
                        && matches!(segments[i - 1], crate::route_fsm::MixedSegment::Ascii { .. });
                    match self.decode_pure_japanese_segment(
                        &running_ctx,
                        kana,
                        &req,
                        after_ascii,
                    ) {
                        Ok((cands, _)) if !cands.is_empty() => {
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

        self.config.beam_width = saved_bw;
        self.config.rescore_alpha = saved_alpha;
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::VocabTrie;

    #[test]
    fn quick_prediction_only_promotes_a_shared_word_with_graph_evidence() {
        let mut words: Vec<_> = ["構成案", "構成員", "構成"].into_iter().map(|s| CandidateItem {
            text: s.into(), source: "graph_predict".into(), score: 1.0,
            edit_kind: EditKind::Exact, reading_verified: true,
        }).collect();
        assert!(!promote_shared_word(&mut words, "構".into()));
        assert!(!promote_shared_word(&mut words, "構成案".into()));
        assert!(promote_shared_word(&mut words, "構成".into()));
        assert_eq!(words.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
            ["構成", "構成案", "構成員"]);
    }

    #[test]
    fn lexical_prediction_keeps_context_and_observes_personal_updates_without_a_model() {
        let mut kanji = b"KRUKLX01".to_vec();
        kanji.resize(24, 0);
        let mut vocab = b"KRUVOC01".to_vec();
        vocab.extend(1u32.to_le_bytes()); // Empty root node.
        vocab.resize(40, 0);
        let lexical = LexicalPredictor {
            kanji: KanjiReadingsTable::from_bytes(kanji).unwrap(),
            lexicon: VocabTrie::from_bytes(vocab).unwrap(),
            english: None,
            graph: None,
            personal: Mutex::new(Arc::new(PersonalIndex::new(100))),
        };
        let mut req = PredictRequest {
            prefix_reading: "よろ".into(),
            left_context: "ご確認".into(),
            private: false,
            limit: 8,
            budget_ms: 0,
        };
        let snapshot = lexical.personal();
        assert!(lexical.personal_mut().record_commit_with_prev(
            Some("ご確認"),
            "よろしく",
            "宜しく",
            false
        ));
        assert!(snapshot.prefix_predictions("よろ", 1).is_empty());
        let top = |req: &PredictRequest| lexical.predict(req).candidates.remove(0).source;
        assert_eq!(top(&req), "personal_bigram");
        req.left_context.clear();
        assert_eq!(top(&req), "personal_history");
        req.private = true;
        assert_eq!(top(&req), "phrase_prefix");
        req.private = false;
        lexical.personal_mut().clear_history();
        assert_eq!(top(&req), "phrase_prefix");
    }
}
