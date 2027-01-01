//! Track partial automatic conversions and optionally emit per-request release evidence.
use crate::{CandidateItem, ConvertResult};
use serde_json::json;
use std::cell::Cell;
use std::io::Write;
use std::sync::OnceLock;
use std::time::Instant;

#[derive(Clone, Copy, Default)]
struct Inference {
    decode_calls: usize,
    decode_ms: f64,
    max_decode_ms: f64,
    min_cpu_threads: Option<i32>,
    first_prefix_tokens: usize,
    reused_tokens: usize,
    failed: bool,
    deadline_exceeded: bool,
    neural_chunk: bool,
}

// Conversion requests execute sequentially on the calling thread (CharLM may internally fan out
// large Q8 matmul rows across its bounded `MatmulPool` and join before returning).
thread_local! {
    static CURRENT: Cell<Option<Inference>> = const { Cell::new(None) };
}

fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("KAERU_RELEASE_METRICS").as_deref() == Ok("1"))
}

fn update(record: impl FnOnce(&mut Inference)) {
    if let Some(mut inference) = CURRENT.get() {
        record(&mut inference);
        CURRENT.set(Some(inference));
    } else if enabled() {
        // Prediction and continuation decoding can run outside the conversion FSM.
        // Report even a recovered error so a partial response cannot pass the gate.
        let mut inference = Inference::default();
        record(&mut inference);
        if inference.failed || inference.deadline_exceeded {
            let metric = json!({
                "intent": "auxiliary",
                "ok": false,
                "deadline_exceeded": inference.deadline_exceeded,
                "inference_failed": inference.failed,
            });
            let _ = writeln!(std::io::stderr(), "KAERU_METRIC {metric}");
        }
    }
}

pub(crate) fn record_neural_decode(calls: usize, ms: f64, cpu_threads: usize) {
    let threads = cpu_threads.clamp(1, i32::MAX as usize) as i32;
    update(|inference| {
        inference.decode_calls += calls.max(1);
        inference.decode_ms += ms;
        inference.max_decode_ms = inference.max_decode_ms.max(ms);
        inference.min_cpu_threads = Some(
            inference
                .min_cpu_threads
                .map_or(threads, |cur| cur.min(threads)),
        );
    });
}

pub(crate) fn record_failure() {
    update(|inference| inference.failed = true);
}

pub(crate) fn record_deadline(deadline: Option<Instant>) {
    update(|inference| {
        inference.deadline_exceeded |= deadline.is_some_and(|end| Instant::now() >= end);
    });
}

// The assembled source is "neural_chunked" even when every chunk fell back.
pub(crate) fn record_chunks(chunks: &[Vec<CandidateItem>]) {
    update(|inference| {
        inference.neural_chunk |= chunks.iter().any(|chunk| {
            chunk.first().is_some_and(|c| {
                matches!(
                    c.source.as_str(),
                    "neural_beam" | "neural_fast" | "cursor_beam"
                )
            })
        });
    });
}

pub(crate) fn measure(
    automatic: bool,
    budget_ms: u32,
    convert: impl FnOnce() -> Result<ConvertResult, String>,
) -> Result<ConvertResult, String> {
    if !enabled() && !automatic {
        return convert();
    }
    measure_into(
        enabled().then(std::io::stderr),
        automatic,
        budget_ms,
        convert,
    )
}

fn measure_into(
    writer: Option<impl Write>,
    automatic: bool,
    budget_ms: u32,
    convert: impl FnOnce() -> Result<ConvertResult, String>,
) -> Result<ConvertResult, String> {
    let previous = CURRENT.replace(Some(Inference::default()));
    let start = Instant::now();
    let result = convert();
    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    let inference = CURRENT.replace(previous).unwrap();
    // The decoder can recover with partial candidates. Never cache those for Space.
    let result = if automatic
        && (inference.failed || inference.deadline_exceeded || elapsed_ms > budget_ms as f64)
    {
        Err("incomplete automatic conversion; run an explicit conversion on demand".into())
    } else {
        result
    };
    let Some(mut writer) = writer else {
        return result;
    };
    let candidates = result.as_ref().map_or(&[][..], |r| r.candidates.as_slice());
    let neural = candidates
        .iter()
        .any(|candidate| match candidate.source.as_str() {
            "neural_beam"
            | "neural_fast"
            | "cursor_beam"
            | "kaeru_neural_typo"
            | "neural_lattice" => true,
            "neural_chunked" | "cursor_beam_chunked" => inference.neural_chunk,
            _ => false,
        });
    // Keep typed text, candidates, context and error strings out of release logs.
    let metric = json!({
        "intent": if automatic { "prepared" } else { "full" },
        "elapsed_ms": elapsed_ms,
        "budget_ms": budget_ms,
        "deadline_exceeded": inference.deadline_exceeded,
        "inference_failed": inference.failed || result.is_err(),
        "decode_calls": inference.decode_calls,
        "decode_ms": inference.decode_ms,
        "max_decode_ms": inference.max_decode_ms,
        "min_cpu_threads": inference.min_cpu_threads,
        "first_prefix_tokens": inference.first_prefix_tokens,
        "reused_tokens": inference.reused_tokens,
        "has_neural_candidate": neural,
        "top_source": candidates.first().map(|c| c.source.as_str()),
        "ok": result.is_ok(),
    });
    // The client treats missing evidence as a failure. A closed pipe must not break the IME.
    let _ = writeln!(writer, "KAERU_METRIC {metric}");
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DecoderMode, EditKind};
    use serde_json::Value;
    use std::time::Duration;

    fn conversion(sources: &[&str]) -> ConvertResult {
        ConvertResult {
            candidates: sources
                .iter()
                .map(|source| CandidateItem {
                    text: "PRIVATE".into(),
                    source: (*source).into(),
                    score: 0.0,
                    edit_kind: EditKind::Exact,
                    reading_verified: true,
                })
                .collect(),
            mode: DecoderMode::NeuralBeam,
            elapsed_us: 0,
            hallucination_blocked: 0,
            confidence: 0.,
            trace: Default::default(),
        }
    }

    fn parse(output: Vec<u8>) -> Value {
        let line = String::from_utf8(output).unwrap();
        assert_eq!(line.lines().count(), 1);
        assert!(!line.contains("PRIVATE"));
        serde_json::from_str(line.strip_prefix("KAERU_METRIC ").unwrap()).unwrap()
    }

    #[test]
    fn partial_success_retains_earlier_failures_and_timeouts() {
        let mut output = Vec::new();
        let result = measure_into(Some(&mut output), false, 200, || {
            record_neural_decode(1, 5.0, 4);
            record_failure();
            record_deadline(Some(Instant::now()));
            record_neural_decode(1, 3.0, 2);
            record_deadline(Some(Instant::now() + Duration::from_secs(60)));
            Ok(conversion(&["lexicon_exact", "neural_beam"]))
        })
        .unwrap();
        assert_eq!(result.candidates[0].text, "PRIVATE");
        let metric = parse(output);
        assert!(metric["elapsed_ms"].as_f64().unwrap() >= 0.0);
        assert_eq!(metric["intent"], "full");
        assert_eq!(metric["budget_ms"], 200);
        assert_eq!(metric["decode_calls"], 2);
        assert_eq!(metric["min_cpu_threads"], 2);
        assert_eq!(metric["inference_failed"], true);
        assert_eq!(metric["deadline_exceeded"], true);
        assert_eq!(metric["has_neural_candidate"], true);
        assert_eq!(metric["top_source"], "lexicon_exact");
        assert_eq!(metric["ok"], true);
    }

    #[test]
    fn automatic_partial_result_is_rejected_even_without_logging() {
        let result = measure_into(None::<Vec<u8>>, true, 500, || {
            record_failure();
            Ok(conversion(&["literal"]))
        });
        assert!(
            result.is_err(),
            "partial conversion must not replace full Space candidates"
        );
    }

    #[test]
    fn failed_request_does_not_leak_into_next_conversion() {
        let mut output = Vec::new();
        let result = measure_into(Some(&mut output), false, 100, || {
            record_neural_decode(1, 4.0, 1);
            record_failure();
            record_deadline(Some(Instant::now()));
            Err("PRIVATE".into())
        });
        assert_eq!(result.unwrap_err(), "PRIVATE");
        let metric = parse(output);
        assert_eq!(metric["inference_failed"], true);
        assert_eq!(metric["ok"], false);
        assert_eq!(metric["top_source"], Value::Null);
        assert_eq!(metric["has_neural_candidate"], false);

        let mut output = Vec::new();
        measure_into(Some(&mut output), true, 50, || Ok(conversion(&["literal"]))).unwrap();
        let metric = parse(output);
        assert_eq!(metric["intent"], "prepared");
        assert_eq!(metric["decode_calls"], 0);
        assert_eq!(metric["inference_failed"], false);
        assert_eq!(metric["deadline_exceeded"], false);
        assert_eq!(metric["has_neural_candidate"], false);
    }

    #[test]
    fn chunked_fallback_alone_is_not_neural_evidence() {
        for (source, neural) in [("neural_beam", true), ("lexicon_lattice", false)] {
            let mut output = Vec::new();
            measure_into(Some(&mut output), false, 100, || {
                record_neural_decode(1, 2.0, 1);
                record_chunks(&[
                    conversion(&["literal"]).candidates,
                    conversion(&[source]).candidates,
                ]);
                Ok(conversion(&["neural_chunked"]))
            })
            .unwrap();
            let metric = parse(output);
            assert_eq!(metric["has_neural_candidate"], neural);
        }
    }
}
