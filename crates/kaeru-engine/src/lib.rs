//! `kaeru-engine`: OS-agnostic Pure-Rust Japanese/Bilingual conversion & prediction engine.
//!
//! Zero hard dependencies on IBus, Tauri, or Mozc. Dynamically loads `llama.cpp`
//! (`libllama.so` / `libllama.dylib` / `llama.dll`, MIT) and mmap-friendly Apache-2.0
//! SudachiDict binary lexicons (`KRUKLX01` / `KRUVOC01`).
pub mod candidate_fsm;
pub mod candidate_pool;
mod completion;
pub mod conversion_fsm;
pub mod decoder;
pub mod english;
pub mod graph;
pub mod input_fsm;
pub mod lattice;
pub mod lexicon;
pub mod llama_ffi;
mod parallelism;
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

pub use candidate_fsm::{CandidateAction, CandidateEvent, CandidateMenuFsm, CandidateStage};
pub use candidate_pool::{CandidateLayer, CandidatePool, NUM_CANDIDATE_LAYERS};
pub use conversion_fsm::{ConversionPipelineFsm, ConversionTrace, PipelineStage};
pub use decoder::{
    CandidateItem, ConversionEngine, ConvertRequest, ConvertResult, DecoderMode, EngineConfig,
    LexicalPredictor, PredictRequest, PredictResult, PromptFormat, RetroactiveFix,
};
pub use english::EnglishAssist;
pub use graph::{GraphHint, KnowledgeGraph};
pub use input_fsm::{
    apply_kana_transform, apply_word_case, compose_sticky_live_preview, is_auto_ascii_trigger,
    is_url_or_path_token, to_fullwidth_ascii, to_halfwidth_katakana, ImeKey, ImeModifiers,
    InputCommand, InputKeyFsm, InputModeKind, InputStateSync, KanaTransform, PreeditBuffer,
};
pub use lexicon::{
    KanjiReadingsTable, LatticeEdge, LexiconEntry, LexiconProvider, PrefixEntry, VocabTrie,
};
pub use llama_ffi::{LlamaConfig, LlamaRuntime};
pub use personal::{
    builtin_followup_predictions, can_trigger_zero_query, frecency_score, should_break_chain,
    BigramRecord, PersonalIndex,
};
pub use reading_cursor::{AlignmentReport, CursorState, ReadingAligner};
pub use rewriters::{run_rewriters, RewriterConfig, RewriterPlugin};
pub use route_fsm::{ConversionRoute, ConversionRouteFsm, MixedSegment};
pub use segmenter::{segment_surface, split_reading_chunks};
pub use symbols::{default_symbol_table, lookup_symbols, symbol_candidates, SymbolTable};
pub use tankanji::TankanjiIndex;
pub use typo::{expand_typo_variants, EditKind};
