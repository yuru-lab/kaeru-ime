//! Experimental Rust host with sample and real-Mozc paths, not an installed OS IME.
pub mod dictionary;
pub mod engine;
pub mod history;
pub mod ibus;
pub mod interaction;
pub mod ipc;
pub mod model;
pub mod native;
pub mod pipeline;
pub mod resident;
pub mod server;

use serde::{Deserialize, Serialize};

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
    if r.reading.chars().count() > 128 {
        return Err("reading exceeds 128 characters");
    }
    if r.context.chars().count() > 256 {
        return Err("context exceeds 256 characters");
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
