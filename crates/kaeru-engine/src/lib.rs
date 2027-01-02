//! `kaeru-engine`: OS-agnostic 100% Pure-Rust Japanese/Bilingual conversion & prediction engine.
//!
//! Zero external C++ / `llama.cpp` runtime dependencies. Combines read-only mmap Apache-2.0 /
//! BSD-3-Clause binary lexicons (`KRUKLX01` / `KRUVOC01`) with the Pure Rust v2 neural stack
//! (`explorer.k3` INT8 BiGRU + `charlm.kclm` 10-layer Dual-Mode Transformer).
pub mod candidate_pool;
pub mod conversion_fsm;
pub mod decoder;
pub mod english;
pub mod input_fsm;
pub mod lattice;
pub mod lexicon;
pub mod neural;
pub mod personal;
pub mod ranking;
pub mod reading_cursor;
mod release_metrics;
pub mod rewriters;
pub mod romaji;
pub mod route_fsm;
pub mod segmenter;
pub mod symbols;
pub mod tankanji;
pub mod typo;

pub use candidate_pool::{CandidateLayer, CandidatePool, NUM_CANDIDATE_LAYERS};
pub use conversion_fsm::{ConversionPipelineFsm, ConversionTrace, PipelineStage};
pub use decoder::{
    CandidateItem, Completion, ConversionEngine, ConvertRequest, ConvertResult, DecoderMode,
    EngineConfig, LexicalPredictor, PredictRequest, PredictResult, ResidentEngine, RetroactiveFix,
};
pub use english::EnglishAssist;
pub use input_fsm::{
    apply_kana_transform, apply_word_case, compose_sticky_live_preview, is_auto_ascii_trigger,
    is_url_or_path_token, to_fullwidth_ascii, to_halfwidth_katakana, ImeKey, ImeModifiers,
    InputCommand, InputKeyFsm, InputModeKind, InputStateSync, KanaTransform, PreeditBuffer,
};
pub use lexicon::{
    KanjiReadingsTable, LatticeEdge, LexiconEntry, LexiconProvider, PrefixEntry, VocabTrie,
};
pub use neural::{
    resolve_cpu_threads, DecodeMode, InferenceGate, NeuralAssets, NeuralCandidate, NeuralEngine,
    NeuralError, NeuralLexicons, NeuralResult, ResidentState, CHARLM_FILENAME, CHARLM_MAGIC,
    EXPLORER_FILENAME, EXPLORER_MAGIC,
};
pub use personal::{
    can_trigger_zero_query, frecency_score, should_break_chain, BigramRecord, PersonalIndex,
};
pub use reading_cursor::{AlignmentReport, CursorState, ReadingAligner};
pub use rewriters::{run_rewriters, RewriterConfig, RewriterPlugin};
pub use route_fsm::{ConversionRoute, ConversionRouteFsm, MixedSegment};
pub use segmenter::{segment_surface, split_reading_chunks};
pub use symbols::{
    default_symbol_table, lookup_symbols, SymbolCategory, SymbolEntry, SymbolTable,
};
pub use tankanji::TankanjiIndex;
pub use typo::{expand_typo_variants, EditKind};
