//! Hardware benchmark & interactive REPL for Kaeru IME Pure Rust v2 (`crates/kaeru-engine`).
use kaeru_engine::{
    resolve_cpu_threads, ConversionEngine, ConvertRequest, DecoderMode, EngineConfig,
    EnglishAssist, KanjiReadingsTable, NeuralAssets, NeuralEngine, NeuralLexicons, PersonalIndex,
    PredictRequest, VocabTrie,
};
use serde::Deserialize;
use serde_json::json;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

#[derive(Deserialize)]
struct AjimeeItem {
    #[serde(default)]
    context_text: String,
    input: String,
    expected_output: Vec<String>,
}

fn val<'a>(args: &'a [String], key: &str) -> Option<&'a str> {
    args.iter()
        .position(|v| v == key)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

fn normalize_relaxed(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        let mapped = match ch {
            '\u{FF01}'..='\u{FF5E}' => char::from_u32(ch as u32 - 0xFEE0).unwrap_or(ch),
            '\u{3000}' => ' ',
            other => other,
        };
        for lc in mapped.to_lowercase() {
            out.push(lc);
        }
    }
    out
}

fn main() {
    if let Err(err) = run() {
        eprintln!("kaeru-engine-bench error: {err}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 || args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "kaeru-engine-bench (Pure Rust v2)\n\
             Usage:\n\
               kaeru-engine-bench --model-dir DIR --lexicon-dir DIR [--mode beam|fast] \\\n\
                 [--threads 0|1|2|4] [--ajimee FILE | --repl]"
        );
        return Ok(());
    }

    let model_dir = PathBuf::from(
        val(&args, "--model-dir").ok_or("missing required --model-dir DIR")?,
    );
    let lex_dir = PathBuf::from(
        val(&args, "--lexicon-dir").ok_or("missing required --lexicon-dir DIR")?,
    );
    let mode = match val(&args, "--mode").unwrap_or("beam") {
        "fast" | "neural-fast" => DecoderMode::NeuralFast,
        _ => DecoderMode::NeuralBeam,
    };
    let budget_ms: u32 = val(&args, "--budget-ms")
        .unwrap_or("500")
        .parse()
        .map_err(|_| "invalid --budget-ms")?;
    let threads_arg: usize = val(&args, "--threads")
        .unwrap_or("0")
        .parse()
        .map_err(|_| "invalid --threads")?;
    let resolved_threads = resolve_cpu_threads(threads_arg);

    let t_open = Instant::now();
    let assets = NeuralAssets::from_dir(&model_dir);
    let neural = NeuralEngine::open_with_threads(&assets, resolved_threads)?;
    let kanji = KanjiReadingsTable::open(&lex_dir.join("kanji_readings.klex"))?;
    let vocab = VocabTrie::open(&lex_dir.join("vocab_trie.klex"))?;
    let lexicons = Arc::new(NeuralLexicons::open(&lex_dir, Some(&model_dir))?);
    let mut engine = ConversionEngine::new(
        neural,
        assets,
        lexicons,
        kanji,
        vocab,
        PersonalIndex::new(500),
        EngineConfig {
            mode,
            cpu_threads: threads_arg,
            ..EngineConfig::default()
        },
    );
    if let Ok(eng) = EnglishAssist::load_from_dir(&lex_dir) {
        engine = engine.with_english(eng);
    }
    eprintln!(
        "[kaeru-engine-bench] loaded Pure Rust v2 ({resolved_threads}T) in {:.1} ms",
        t_open.elapsed().as_secs_f64() * 1000.0
    );

    if let Some(ajimee_path) = val(&args, "--ajimee") {
        let raw = std::fs::read_to_string(ajimee_path)
            .map_err(|e| format!("failed to read {ajimee_path}: {e}"))?;
        let items: Vec<AjimeeItem> = serde_json::from_str(&raw)
            .map_err(|e| format!("failed to parse AJIMEE JSON: {e}"))?;
        let mut exact = 0usize;
        let mut relaxed = 0usize;
        let mut top5 = 0usize;
        let mut latencies = Vec::with_capacity(items.len());
        for item in &items {
            let res = engine.convert(&ConvertRequest {
                reading: item.input.clone(),
                left_context: item.context_text.clone(),
                raw_ascii: String::new(),
                private: false,
                max_candidates: 8,
                budget_ms,
                allow_typos: false,
            })?;
            latencies.push(res.elapsed_us as f64 / 1000.0);
            if let Some(top) = res.candidates.first() {
                if item.expected_output.iter().any(|g| g == &top.text) {
                    exact += 1;
                }
                let norm_top = normalize_relaxed(&top.text);
                if item
                    .expected_output
                    .iter()
                    .any(|g| normalize_relaxed(g) == norm_top)
                {
                    relaxed += 1;
                }
            }
            if res
                .candidates
                .iter()
                .take(5)
                .any(|c| item.expected_output.iter().any(|g| g == &c.text))
            {
                top5 += 1;
            }
        }
        latencies.sort_by(|a, b| a.total_cmp(b));
        let p50 = latencies.get(latencies.len() / 2).copied().unwrap_or(0.0);
        let p95 = latencies
            .get((latencies.len() * 95) / 100)
            .copied()
            .unwrap_or(0.0);
        println!(
            "{}",
            serde_json::to_string_pretty(&json!({
                "total": items.len(),
                "exact_top1": exact,
                "exact_top1_pct": 100.0 * exact as f64 / items.len().max(1) as f64,
                "relaxed_top1": relaxed,
                "relaxed_top1_pct": 100.0 * relaxed as f64 / items.len().max(1) as f64,
                "top5": top5,
                "p50_ms": p50,
                "p95_ms": p95,
            }))
            .unwrap()
        );
        return Ok(());
    }

    // Interactive JSON/line REPL (`reading` or `left\treading` or `predict:reading`)
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    for line in stdin.lock().lines() {
        let line = line.map_err(|e| e.to_string())?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(pfx) = trimmed.strip_prefix("predict:") {
            let pred = engine.predict(&PredictRequest {
                prefix_reading: pfx.to_string(),
                left_context: String::new(),
                private: false,
                limit: 8,
                budget_ms,
            })?;
            writeln!(stdout, "{}", serde_json::to_string(&pred).unwrap())
                .map_err(|e| e.to_string())?;
        } else {
            let (ctx, reading) = trimmed.split_once('\t').unwrap_or(("", trimmed));
            let res = engine.convert(&ConvertRequest {
                reading: reading.to_string(),
                left_context: ctx.to_string(),
                raw_ascii: String::new(),
                private: false,
                max_candidates: 8,
                budget_ms,
                allow_typos: true,
            })?;
            writeln!(stdout, "{}", serde_json::to_string(&res).unwrap())
                .map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}
