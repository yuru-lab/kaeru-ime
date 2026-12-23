//! Kaeru IME: local-first Japanese/Bilingual AI IME (Pure Rust FSM core + macOS IMK + Windows TSF + Linux IBus).
#[cfg(target_os = "linux")]
pub mod admission;
pub mod config;
pub mod diag_log;
pub mod dictionary;
pub mod engine;
pub mod learning;
pub mod ibus;
pub mod interaction;
pub mod model;
pub mod stats;
pub mod tsf_server;
mod vault;
#[cfg(windows)]
mod windows_security;

use serde::{Deserialize, Serialize};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum EditKind {
    #[default]
    Exact,
    SingleNOmission,
    SmallKana,
    Dakuten,
    ParticleSlip,
    TrailingSlip,
    Transposition,
}

impl EditKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Exact => "exact",
            Self::SingleNOmission => "single_n",
            Self::SmallKana => "small_kana",
            Self::Dakuten => "dakuten",
            Self::ParticleSlip => "particle_slip",
            Self::TrailingSlip => "trailing_slip",
            Self::Transposition => "transposition",
        }
    }

    pub fn is_reading_modified(self) -> bool {
        self != Self::Exact
    }

    pub fn default_penalty(self) -> f32 {
        match self {
            Self::Exact => 0.0,
            Self::ParticleSlip => 0.35,
            Self::SingleNOmission => 0.45,
            Self::SmallKana => 0.45,
            Self::TrailingSlip => 0.40,
            Self::Dakuten => 0.65,
            Self::Transposition => 0.75,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct CandidateMetadata {
    pub candidate_id: u32,
    pub original_reading: String,
    pub candidate_reading: String,
    pub edit_kind: EditKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mozc_rank: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mozc_cost: Option<i32>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct SegmentOption {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost: Option<i32>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct SegmentChoice {
    pub reading: String,
    pub options: Vec<SegmentOption>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
    #[default]
    Normal,
    Password,
    Pin,
    Sensitive,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub reading: String,
    #[serde(default)]
    pub context: String,
    #[serde(default)]
    pub kind: InputKind,
    #[serde(default)]
    pub private: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Candidate {
    pub text: String,
    pub source: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    pub revision: u64,
    pub candidates: Vec<Candidate>,
    pub phase: String,
    pub detail: String,
    pub base_us: u64,
    pub total_us: u64,
}

pub fn validate_request(r: &Request) -> Result<(), &'static str> {
    if r.reading.chars().count() > 256 {
        return Err("reading exceeds 256 characters");
    }
    if r.context.chars().count() > 512 {
        return Err("context exceeds 512 characters");
    }
    if r.reading
        .chars()
        .chain(r.context.chars())
        .any(|c| c.is_control() && c != '\n')
    {
        return Err("control characters are not accepted");
    }
    Ok(())
}
