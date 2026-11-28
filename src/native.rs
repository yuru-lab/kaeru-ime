//! Length-bounded import and candidate-index projection for a standalone Mozc
//! converter snapshot. This is not a Mozc session protocol or an installed IME.
use crate::{InputKind, Request, Snapshot};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::io::Read;
use std::path::Path;

pub const MAX_NATIVE_BYTES: u64 = 512 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NativeCandidate {
    /// Original converter index within this segment/snapshot, NOT a session ID.
    pub index: u32,
    pub text: String,
    pub cost: i32,
    pub content_reading: String,
    pub content_text: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NativeSegment {
    pub index: u32,
    pub reading: String,
    pub total_candidates: u32,
    pub candidates: Vec<NativeCandidate>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NativeTimings {
    pub initialization_us: u64,
    pub conversion_us: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NativeSpanCandidate {
    pub start_segment: u32,
    pub end_segment: u32,
    pub reading: String,
    pub text: String,
    pub cost: i32,
    #[serde(default)]
    pub native_ranks: Vec<u32>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NativeConversion {
    pub format_version: u32,
    pub backend: String,
    pub mozc_revision: String,
    pub reading: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timings: Option<NativeTimings>,
    pub segments: Vec<NativeSegment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub span_candidates: Vec<NativeSpanCandidate>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NativePredictionCandidate {
    pub index: u32,
    pub text: String,
    pub key: String,
    pub cost: i32,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct NativePrediction {
    pub format_version: u32,
    pub backend: String,
    pub reading: String,
    pub candidates: Vec<NativePredictionCandidate>,
}

impl NativePrediction {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() as u64 > MAX_NATIVE_BYTES {
            return Err("native prediction exceeds size limit".into());
        }
        let parsed: Self = serde_json::from_slice(bytes)
            .map_err(|e| format!("invalid native prediction JSON: {e}"))?;
        if parsed.format_version != 1 {
            return Err("unsupported native prediction format_version".into());
        }
        Ok(parsed)
    }
}

fn valid_text(text: &str, empty_allowed: bool) -> bool {
    (empty_allowed || !text.is_empty())
        && text.chars().count() <= 128
        && !text.chars().any(char::is_control)
}

impl NativeConversion {
    pub fn from_path(path: &Path) -> Result<Self, String> {
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        let mut bytes = Vec::new();
        file.take(MAX_NATIVE_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        if bytes.len() as u64 > MAX_NATIVE_BYTES {
            return Err("native snapshot exceeds 512 KiB".into());
        }
        Self::from_bytes(&bytes)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() as u64 > MAX_NATIVE_BYTES {
            return Err("native snapshot exceeds 512 KiB".into());
        }
        let conversion: Self = serde_json::from_slice(bytes)
            .map_err(|_| "invalid native conversion snapshot".to_string())?;
        conversion.validate()?;
        Ok(conversion)
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.format_version != 1 || self.backend != "mozc_converter" {
            return Err("unsupported native snapshot format/backend".into());
        }
        if self.mozc_revision.len() != 40
            || !self.mozc_revision.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("Mozc source revision must be a full commit hash".into());
        }
        if !valid_text(&self.reading, false) || self.segments.is_empty() || self.segments.len() > 32
        {
            return Err("invalid native reading/segment count".into());
        }
        let mut combined = String::new();
        for (position, segment) in self.segments.iter().enumerate() {
            if segment.index as usize != position
                || !valid_text(&segment.reading, false)
                || segment.candidates.is_empty()
                || segment.candidates.len() > 64
                || segment.total_candidates < segment.candidates.len() as u32
            {
                return Err("invalid native segment".into());
            }
            combined.push_str(&segment.reading);
            let mut seen = HashSet::new();
            for candidate in &segment.candidates {
                if candidate.index >= segment.total_candidates
                    || !seen.insert(candidate.index)
                    || !valid_text(&candidate.text, false)
                    || !valid_text(&candidate.content_reading, true)
                    || !valid_text(&candidate.content_text, true)
                {
                    return Err("invalid native candidate".into());
                }
            }
        }
        if combined != self.reading {
            let norm_width = |s: &str| -> String {
                s.chars()
                    .map(|c| match c {
                        '\u{FF01}'..='\u{FF5E}' => char::from_u32(c as u32 - 0xFEE0).unwrap_or(c),
                        '\u{3000}' => ' ',
                        _ => c,
                    })
                    .collect()
            };
            if norm_width(&combined) != norm_width(&self.reading) {
                return Err("segment readings do not reconstruct the input".into());
            }
        }
        if self.span_candidates.len() > 64 {
            return Err("too many native span candidates".into());
        }
        for sc in &self.span_candidates {
            if sc.start_segment >= sc.end_segment
                || (sc.end_segment as usize) > self.segments.len()
                || !valid_text(&sc.reading, false)
                || !valid_text(&sc.text, false)
            {
                return Err("invalid native span candidate".into());
            }
            if sc.native_ranks.len() > 128 {
                return Err("invalid native rank provenance".into());
            }
            let reading: String = self.segments[sc.start_segment as usize..sc.end_segment as usize]
                .iter()
                .map(|s| s.reading.as_str())
                .collect();
            if sc.reading != reading {
                return Err("native span reading does not match its segments".into());
            }
        }
        Ok(())
    }

    /// Restrict the model to eight distinct surfaces while retaining all original
    /// native candidates for index projection. Duplicate surfaces are NOT dropped.
    pub fn model_candidates(&self, segment_index: usize) -> Result<Vec<String>, String> {
        let segment = self.segments.get(segment_index).ok_or("invalid segment")?;
        let mut seen = HashSet::new();
        Ok(segment
            .candidates
            .iter()
            .filter_map(|c| seen.insert(c.text.clone()).then_some(c.text.clone()))
            .take(8)
            .collect())
    }

    pub fn request(
        &self,
        segment_index: usize,
        context: String,
        kind: InputKind,
        private: bool,
    ) -> Result<Request, String> {
        let segment = self.segments.get(segment_index).ok_or("invalid segment")?;
        Ok(Request {
            reading: if kind == InputKind::Normal {
                segment.reading.clone()
            } else {
                String::new()
            },
            context: if kind == InputKind::Normal {
                context
            } else {
                String::new()
            },
            kind,
            private,
        })
    }

    pub fn project(
        &self,
        segment_index: usize,
        snapshot: &Snapshot,
    ) -> Result<NativeOrder, String> {
        let segment = self.segments.get(segment_index).ok_or("invalid segment")?;
        let original_order: Vec<u32> = segment.candidates.iter().map(|c| c.index).collect();
        if snapshot.phase == "suppressed" {
            return Ok(NativeOrder {
                mozc_revision: self.mozc_revision.clone(),
                revision: snapshot.revision,
                segment_index: segment.index,
                phase: snapshot.phase.clone(),
                detail: snapshot.detail.clone(),
                candidate_order: Vec::new(),
                selected_text: None,
                base_us: snapshot.base_us,
                total_us: snapshot.total_us,
            });
        }
        let model_candidates = self.model_candidates(segment_index)?;
        let ranked: Vec<String> = snapshot.candidates.iter().map(|c| c.text.clone()).collect();
        let expected: HashSet<&String> = model_candidates.iter().collect();
        let actual: HashSet<&String> = ranked.iter().collect();
        if ranked.len() != model_candidates.len() || actual != expected {
            return Err("ranking does not preserve native candidate surfaces".into());
        }
        let mut order = original_order;
        if snapshot.phase == "reranked" && ranked != model_candidates {
            // Stable grouping by surface, then unchanged tail. Original native
            // indices carry the identity even when different candidates share text.
            order.sort_by_key(|index| {
                let text = &segment
                    .candidates
                    .iter()
                    .find(|c| c.index == *index)
                    .unwrap()
                    .text;
                ranked.iter().position(|s| s == text).unwrap_or(usize::MAX)
            });
        }
        let selected_text = order.first().map(|index| {
            segment
                .candidates
                .iter()
                .find(|c| c.index == *index)
                .unwrap()
                .text
                .clone()
        });
        Ok(NativeOrder {
            mozc_revision: self.mozc_revision.clone(),
            revision: snapshot.revision,
            segment_index: segment.index,
            phase: snapshot.phase.clone(),
            detail: snapshot.detail.clone(),
            candidate_order: order,
            selected_text,
            base_us: snapshot.base_us,
            total_us: snapshot.total_us,
        })
    }
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct NativeOrder {
    pub mozc_revision: String,
    pub revision: u64,
    pub segment_index: u32,
    pub phase: String,
    pub detail: String,
    pub candidate_order: Vec<u32>,
    pub selected_text: Option<String>,
    pub base_us: u64,
    pub total_us: u64,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Candidate;
    fn fixture() -> NativeConversion {
        NativeConversion {
            format_version: 1,
            backend: "mozc_converter".into(),
            mozc_revision: "a".repeat(40),
            reading: "はし".into(),
            timings: None,
            segments: vec![NativeSegment {
                index: 0,
                reading: "はし".into(),
                total_candidates: 3,
                candidates: vec![(0, "橋"), (1, "箸"), (2, "橋")]
                    .into_iter()
                    .map(|(index, text)| NativeCandidate {
                        index,
                        text: text.into(),
                        cost: 100,
                        content_reading: "はし".into(),
                        content_text: text.into(),
                    })
                    .collect(),
            }],
            span_candidates: Vec::new(),
        }
    }
    fn snapshot(phase: &str, texts: &[&str]) -> Snapshot {
        Snapshot {
            revision: 7,
            candidates: texts
                .iter()
                .map(|s| Candidate {
                    text: (*s).into(),
                    source: "external_ime".into(),
                })
                .collect(),
            phase: phase.into(),
            detail: "test".into(),
            base_us: 1,
            total_us: 2,
        }
    }
    #[test]
    fn span_ranges_must_match_segment_readings() {
        let mut conv = fixture();
        conv.span_candidates.push(NativeSpanCandidate {
            start_segment: 0,
            end_segment: 1,
            reading: "かみ".into(),
            text: "紙".into(),
            cost: 100,
            native_ranks: Vec::new(),
        });
        assert!(conv.validate().is_err());
        conv.span_candidates[0].reading = conv.segments[0].reading.clone();
        assert!(conv.validate().is_ok());
        conv.span_candidates[0].end_segment = 2;
        assert!(conv.validate().is_err());
    }
    #[test]
    fn validates_and_retains_duplicate_surfaces() {
        let c = fixture();
        assert!(c.validate().is_ok());
        assert_eq!(c.model_candidates(0).unwrap(), vec!["橋", "箸"]);
        assert_eq!(c.segments[0].candidates.len(), 3);
    }
    #[test]
    fn baseline_keeps_exact_original_order() {
        let c = fixture();
        assert_eq!(
            c.project(0, &snapshot("base", &["橋", "箸"]))
                .unwrap()
                .candidate_order,
            vec![0, 1, 2]
        );
    }
    #[test]
    fn unchanged_ranking_keeps_duplicates_in_place() {
        let c = fixture();
        assert_eq!(
            c.project(0, &snapshot("reranked", &["橋", "箸"]))
                .unwrap()
                .candidate_order,
            vec![0, 1, 2]
        );
    }
    #[test]
    fn reordering_preserves_original_indices() {
        let c = fixture();
        assert_eq!(
            c.project(0, &snapshot("reranked", &["箸", "橋"]))
                .unwrap()
                .candidate_order,
            vec![1, 0, 2]
        );
    }
    #[test]
    fn rejects_invented_surface() {
        assert!(fixture()
            .project(0, &snapshot("reranked", &["橋", "知らない語"]))
            .is_err());
    }
    #[test]
    fn rejects_duplicate_ids() {
        let mut c = fixture();
        c.segments[0].candidates[1].index = 0;
        assert!(c.validate().is_err());
    }
    #[test]
    fn rejects_broken_boundaries() {
        let mut c = fixture();
        c.reading = "はしを".into();
        assert!(c.validate().is_err());
    }
    #[test]
    fn rejects_unknown_version() {
        let mut c = fixture();
        c.format_version = 2;
        assert!(c.validate().is_err());
    }
    #[test]
    fn round_trip() {
        let c = fixture();
        assert_eq!(
            NativeConversion::from_bytes(&serde_json::to_vec(&c).unwrap()).unwrap(),
            c
        );
    }
    #[test]
    fn sensitive_projection_has_no_text() {
        let c = fixture();
        let p = c.project(0, &snapshot("suppressed", &[])).unwrap();
        assert!(p.candidate_order.is_empty());
        assert!(p.selected_text.is_none());
        assert!(c
            .request(0, "secret".into(), InputKind::Password, false)
            .unwrap()
            .context
            .is_empty());
    }
    #[test]
    fn bound_native_input() {
        assert!(NativeConversion::from_bytes(&vec![b'a'; MAX_NATIVE_BYTES as usize + 1]).is_err());
    }
    #[test]
    fn untouched_segment_metadata() {
        let mut c = fixture();
        c.reading = "はしです".into();
        c.segments.push(NativeSegment {
            index: 1,
            reading: "です".into(),
            total_candidates: 1,
            candidates: vec![NativeCandidate {
                index: 0,
                text: "です".into(),
                cost: 2,
                content_reading: "です".into(),
                content_text: "です".into(),
            }],
        });
        let before = c.clone();
        assert!(c.validate().is_ok());
        c.project(0, &snapshot("reranked", &["箸", "橋"])).unwrap();
        assert_eq!(c, before);
    }
    #[test]
    fn capped_unique_surfaces_preserve_duplicate_and_unscored_tail() {
        let mut c = fixture();
        c.segments[0].candidates = (0..11)
            .map(|index| NativeCandidate {
                index,
                text: if index == 9 {
                    "v0".into()
                } else {
                    format!("v{index}")
                },
                cost: index as i32,
                content_reading: "はし".into(),
                content_text: "test".into(),
            })
            .collect();
        c.segments[0].total_candidates = 11;
        assert!(c.validate().is_ok());
        assert_eq!(c.model_candidates(0).unwrap().len(), 8);
        let order = c
            .project(
                0,
                &snapshot(
                    "reranked",
                    &["v7", "v0", "v1", "v2", "v3", "v4", "v5", "v6"],
                ),
            )
            .unwrap()
            .candidate_order;
        assert_eq!(order, vec![7, 0, 9, 1, 2, 3, 4, 5, 6, 8, 10]);
    }
    #[test]
    fn validates_nonzero_segment_projection() {
        let mut c = fixture();
        c.reading = "はしです".into();
        c.segments.push(NativeSegment {
            index: 1,
            reading: "です".into(),
            total_candidates: 2,
            candidates: vec![
                NativeCandidate {
                    index: 0,
                    text: "です".into(),
                    cost: 0,
                    content_reading: "です".into(),
                    content_text: "です".into(),
                },
                NativeCandidate {
                    index: 1,
                    text: "デス".into(),
                    cost: 1,
                    content_reading: "です".into(),
                    content_text: "デス".into(),
                },
            ],
        });
        assert!(c.validate().is_ok());
        let p = c.project(1, &snapshot("base", &["です", "デス"])).unwrap();
        assert_eq!(p.segment_index, 1);
        assert_eq!(p.selected_text.as_deref(), Some("です"));
        assert_eq!(p.candidate_order, vec![0, 1]);
    }
}

/// Full reading paths from the pinned converter lattice, independent of menu segments.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LatticeEdge {
    pub start: usize,
    pub end: usize,
    pub reading: String,
    pub surface: String,
    pub lid: u16,
    pub rid: u16,
    pub word_cost: i32,
    pub attributes: u16,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LatticeCandidate {
    pub candidate_id: u32,
    pub surface: String,
    pub mozc_cost: i64,
    pub mozc_rank: u32,
    pub source: String,
    pub edges: Vec<LatticeEdge>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LatticeSnapshot {
    pub schema: String,
    pub reading: String,
    pub search_truncated: bool,
    #[serde(default)]
    pub truncation_reason: Option<String>,
    pub expansions: u64,
    pub node_count: u64,
    pub candidates: Vec<LatticeCandidate>,
}
impl LatticeSnapshot {
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() as u64 > MAX_NATIVE_BYTES {
            return Err("lattice response exceeds 512 KiB".into());
        }
        let snapshot: Self =
            serde_json::from_slice(bytes).map_err(|_| "invalid lattice response")?;
        if let Some(reason) = snapshot.truncation_reason.as_deref() {
            if !matches!(
                reason,
                "none" | "time_limit" | "agenda_limit" | "expansion_limit" | "response_limit"
            ) || snapshot.search_truncated == (reason == "none")
            {
                return Err("invalid lattice truncation reason".into());
            }
        }
        if snapshot.schema != "lattice_paths_v1"
            || !valid_text(&snapshot.reading, false)
            || snapshot.candidates.len() > 128
        {
            return Err("invalid lattice schema or bounds".into());
        }
        let mut seen = HashSet::new();
        for (index, candidate) in snapshot.candidates.iter().enumerate() {
            if candidate.candidate_id as usize != index
                || candidate.source != "mozc_lattice"
                || !valid_text(&candidate.surface, false)
                || !seen.insert(&candidate.surface)
                || candidate.edges.is_empty()
                || candidate.edges.len() > 128
            {
                return Err("invalid lattice candidate".into());
            }
            let mut end = 0;
            let mut reading = String::new();
            let mut surface = String::new();
            for edge in &candidate.edges {
                if edge.start != end
                    || edge.end <= end
                    || !valid_text(&edge.reading, false)
                    || !valid_text(&edge.surface, false)
                    || edge.end - edge.start != edge.reading.chars().count()
                {
                    return Err("invalid lattice edge".into());
                }
                end = edge.end;
                reading.push_str(&edge.reading);
                surface.push_str(&edge.surface);
            }
            if reading != snapshot.reading
                || surface != candidate.surface
                || end != reading.chars().count()
            {
                return Err("lattice path does not reconstruct input/output".into());
            }
        }
        Ok(snapshot)
    }
}

#[cfg(test)]
mod lattice_tests {
    use super::*;
    #[test]
    fn lattice_rejects_disconnected_or_forged_paths() {
        let good = serde_json::json!({"schema":"lattice_paths_v1", "reading":"はし",
            "search_truncated":false,"expansions":3,"node_count":2,"candidates":[{
                "candidate_id":0,"surface":"橋","mozc_cost":4,"mozc_rank":0,"source":"mozc_lattice",
                "edges":[{"start":0,"end":2,"reading":"はし","surface":"橋","lid":1,"rid":2,"word_cost":3,"attributes":0}]}]});
        assert!(LatticeSnapshot::from_bytes(&serde_json::to_vec(&good).unwrap()).is_ok());
        let mut reason = good.clone();
        reason["truncation_reason"] = serde_json::json!("none");
        assert!(LatticeSnapshot::from_bytes(&serde_json::to_vec(&reason).unwrap()).is_ok());
        reason["truncation_reason"] = serde_json::json!("time_limit");
        assert!(LatticeSnapshot::from_bytes(&serde_json::to_vec(&reason).unwrap()).is_err());
        reason["search_truncated"] = serde_json::json!(true);
        assert!(LatticeSnapshot::from_bytes(&serde_json::to_vec(&reason).unwrap()).is_ok());
        reason["truncation_reason"] = serde_json::json!("unknown");
        assert!(LatticeSnapshot::from_bytes(&serde_json::to_vec(&reason).unwrap()).is_err());
        for field in ["start", "end"] {
            let mut bad = good.clone();
            bad["candidates"][0]["edges"][0][field] = serde_json::json!(8);
            assert!(LatticeSnapshot::from_bytes(&serde_json::to_vec(&bad).unwrap()).is_err());
        }
        let mut bad = good.clone();
        bad["candidates"][0]["surface"] = serde_json::json!("箸");
        assert!(LatticeSnapshot::from_bytes(&serde_json::to_vec(&bad).unwrap()).is_err());
    }
}
