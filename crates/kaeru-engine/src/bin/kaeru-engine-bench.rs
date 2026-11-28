//! Real-hardware benchmark & interactive REPL for Kaeru v2 (`crates/kaeru-engine`).
use kaeru_engine::{
    ConversionEngine, ConvertRequest, DecoderMode, EngineConfig, EnglishAssist,
    KanjiReadingsTable, KnowledgeGraph, LlamaConfig, LlamaRuntime, PersonalIndex, PredictRequest,
    PromptFormat, VocabTrie,
};
use serde::Deserialize;
use serde_json::json;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

#[derive(Deserialize)]
struct AjimeeItem {
    index: String,
    #[serde(default)]
    context_text: String,
    input: String,
    expected_output: Vec<String>,
}

#[derive(Deserialize)]
struct ExtendedCase {
    id: String,
    #[serde(default)]
    context: String,
    reading: String,
    expected: Vec<String>,
    #[serde(default)]
    forbidden: Vec<String>,
    #[serde(default)]
    must_not_contain: Vec<String>,
}

#[derive(Deserialize)]
struct PredCase {
    #[serde(default)]
    context: String,
    prefix_reading: String,
    expected_any: Vec<String>,
}

#[derive(Deserialize)]
struct ExtendedBench {
    colloquial: Vec<ExtendedCase>,
    tech_business: Vec<ExtendedCase>,
    proper_modern: Vec<ExtendedCase>,
    typo_positive: Vec<ExtendedCase>,
    typo_negative_guard: Vec<ExtendedCase>,
    hallucination_probe: Vec<ExtendedCase>,
    prediction: Vec<PredCase>,
}

#[derive(Deserialize)]
struct Rank20Case {
    id: String,
    #[serde(default)]
    history: Vec<String>,
    #[serde(default)]
    before: String,
    reading: String,
    primary_gold: String,
    #[serde(default)]
    preferred_variants: Vec<String>,
    #[serde(default)]
    wrong_homophones: Vec<String>,
}

#[derive(Deserialize)]
struct EnSpellCase {
    id: String,
    #[serde(default)]
    context: String,
    input: String,
    expected: Vec<String>,
}

#[derive(Deserialize)]
struct EnPredCase {
    #[serde(default)]
    context: String,
    prefix: String,
    expected_any: Vec<String>,
}

#[derive(Deserialize)]
struct BilingualBench {
    en_in_jp: Vec<ExtendedCase>,
    en_spell: Vec<EnSpellCase>,
    en_predict: Vec<EnPredCase>,
}

#[derive(Deserialize)]
struct BatchRow {
    id: String,
    #[serde(default)]
    context: String,
    reading: String,
    #[serde(default)]
    gold: String,
    #[serde(default)]
    domain: String,
}

fn read_rss_mib() -> (f64, f64, f64) {
    let Ok(s) = std::fs::read_to_string("/proc/self/status") else {
        return (0.0, 0.0, 0.0);
    };
    let parse_kb = |key: &str| -> f64 {
        s.lines()
            .find(|l| l.starts_with(key))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(0.0)
            / 1024.0
    };
    (parse_kb("VmRSS:"), parse_kb("RssAnon:"), parse_kb("RssFile:"))
}

fn percentile_ms(mut us: Vec<u64>, p: usize) -> f64 {
    if us.is_empty() {
        return 0.0;
    }
    us.sort_unstable();
    us[(us.len() - 1) * p / 100] as f64 / 1000.0
}

fn edit_distance_chars(a: &str, b: &str) -> usize {
    let av: Vec<char> = a.chars().collect();
    let bv: Vec<char> = b.chars().collect();
    if av.is_empty() {
        return bv.len();
    }
    if bv.is_empty() {
        return av.len();
    }
    let mut prev: Vec<usize> = (0..=bv.len()).collect();
    let mut curr = vec![0usize; bv.len() + 1];
    for (i, &ac) in av.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &bc) in bv.iter().enumerate() {
            let cost = usize::from(ac != bc);
            curr[j + 1] = (prev[j + 1] + 1).min(curr[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[bv.len()]
}

fn is_kanji_char(c: char) -> bool {
    matches!(c, '\u{4E00}'..='\u{9FFF}' | '\u{3400}'..='\u{4DBF}' | '々' | 'ヶ' | 'ヵ')
}

/// Returns `(lcs_matched_kanji, pred_kanji_len, gold_kanji_len)` for fine-grained Kanji F1/recall.
fn kanji_lcs_counts(pred: &str, gold: &str) -> (usize, usize, usize) {
    let pk: Vec<char> = pred.chars().filter(|&c| is_kanji_char(c)).collect();
    let gk: Vec<char> = gold.chars().filter(|&c| is_kanji_char(c)).collect();
    if pk.is_empty() || gk.is_empty() {
        return (0, pk.len(), gk.len());
    }
    let mut prev = vec![0usize; gk.len() + 1];
    let mut curr = vec![0usize; gk.len() + 1];
    for &pc in &pk {
        for (j, &gc) in gk.iter().enumerate() {
            curr[j + 1] = if pc == gc {
                prev[j] + 1
            } else {
                prev[j + 1].max(curr[j])
            };
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    (prev[gk.len()], pk.len(), gk.len())
}

/// Best (edit_distance, ref_chars, best_gold) across acceptable expected outputs.
fn best_cer_against<'a>(pred: &str, expected: &'a [String]) -> (usize, usize, &'a str) {
    let mut best = (usize::MAX, 1usize, expected.first().map(String::as_str).unwrap_or(""));
    for g in expected {
        let ed = edit_distance_chars(pred, g);
        let glen = g.chars().count().max(1);
        if ed * best.1 < best.0 * glen || best.0 == usize::MAX {
            best = (ed, glen, g.as_str());
        }
    }
    best
}

fn val<'a>(args: &'a [String], key: &str) -> Option<&'a str> {
    args.iter()
        .position(|a| a == key)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}

fn parse_mode(s: &str) -> Result<DecoderMode, String> {
    match s {
        "raw-greedy" | "raw_greedy" => Ok(DecoderMode::RawGreedy),
        "cursor-beam" | "reading_cursor_beam" => Ok(DecoderMode::ReadingCursorBeam),
        "neural-lattice" | "neural_lattice" => Ok(DecoderMode::NeuralLattice),
        "hybrid-align" | "hybrid_align_beam" => Ok(DecoderMode::HybridAlignBeam),
        _ => Err(format!("unknown mode: {s}")),
    }
}

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let dylib = PathBuf::from(
        val(&args, "--llama-dylib").unwrap_or(".experiments/llama-build/bin/libllama.so"),
    );
    let model = PathBuf::from(
        val(&args, "--model")
            .unwrap_or(".experiments/v2-assets/models/zenz-v3.2-small-gguf/ggml-model-Q5_K_M.gguf"),
    );
    let lexicon_dir =
        PathBuf::from(val(&args, "--lexicon-dir").unwrap_or(".experiments/v2-assets/lexicon"));
    let mode = parse_mode(val(&args, "--mode").unwrap_or("cursor-beam"))?;
    let prompt_format = match val(&args, "--prompt-format").unwrap_or("zenz") {
        "zenz" => PromptFormat::ZenzV3,
        "kaeru-core" | "kaeru_core_v1" => PromptFormat::KaeruCoreV1,
        "kaeru-core-v2" | "kaeru_core_v2" => PromptFormat::KaeruCoreV2,
        "kaeru-core-v3" | "kaeru_core_v3" => PromptFormat::KaeruCoreV3,
        "plain" => PromptFormat::PlainJapaneseLm,
        other => return Err(format!("unknown prompt-format: {other}")),
    };
    let compat = args.iter().any(|a| a == "--gpt2-compat") || prompt_format == PromptFormat::ZenzV3;
    let threads = val(&args, "--threads")
        .unwrap_or("4")
        .parse::<i32>()
        .map_err(|_| "invalid --threads")?;
    let gpu_layers = val(&args, "--gpu-layers")
        .unwrap_or("0")
        .parse::<i32>()
        .map_err(|_| "invalid --gpu-layers")?;
    let beam_width = val(&args, "--beam-width")
        .unwrap_or("4")
        .parse::<usize>()
        .map_err(|_| "invalid --beam-width")?;
    let budget_ms = val(&args, "--budget-ms")
        .unwrap_or("500")
        .parse::<u32>()
        .map_err(|_| "invalid --budget-ms")?;
    let ajimee_limit = val(&args, "--ajimee-limit")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(200);
    let rescore_model = val(&args, "--rescore-model").map(PathBuf::from);
    let graph_path = val(&args, "--graph").map(PathBuf::from);
    let rescore_alpha = val(&args, "--rescore-alpha")
        .and_then(|s| s.parse::<f32>().ok())
        .unwrap_or(0.75);
    let rescore_skip_margin = val(&args, "--rescore-skip-margin")
        .and_then(|s| s.parse::<f32>().ok())
        .unwrap_or(3.5);
    let self_rescore_alpha = val(&args, "--self-rescore-alpha")
        .and_then(|s| s.parse::<f32>().ok())
        .unwrap_or(0.0);
    let beam_prune_margin = val(&args, "--beam-prune-margin")
        .and_then(|s| s.parse::<f32>().ok())
        .unwrap_or(3.0);
    let dump_beams_path = val(&args, "--dump-beams").map(PathBuf::from);
    let batch_input = val(&args, "--batch-input").map(PathBuf::from);
    let batch_output = val(&args, "--batch-output").map(PathBuf::from);
    let speculative_drafts = val(&args, "--speculative-drafts").map(PathBuf::from);
    let draft_window = val(&args, "--draft-window")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(12);
    let mut dumped_beams: Vec<serde_json::Value> = Vec::new();

    let kanji = KanjiReadingsTable::open(&lexicon_dir.join("kanji_readings.klex"))?;
    let vocab = VocabTrie::open(&lexicon_dir.join("vocab_trie.klex"))?;
    let llama = LlamaRuntime::load(
        &dylib,
        &model,
        LlamaConfig {
            n_ctx: 512,
            n_batch: 192,
            n_seq_max: (beam_width * 2 + 2).max(10) as u32,
            n_threads: threads,
            n_gpu_layers: gpu_layers,
            gpt2_pretokenizer_compat: compat,
        },
    )?;

    let mut engine = ConversionEngine::new(
        llama,
        kanji,
        vocab,
        PersonalIndex::new(1000),
        EngineConfig {
            mode,
            prompt_format,
            beam_width,
            rescore_alpha,
            rescore_skip_margin,
            self_rescore_alpha,
            beam_prune_margin,
            ..EngineConfig::default()
        },
    );
    if let Some(gp) = graph_path.or_else(|| {
        if prompt_format == PromptFormat::KaeruCoreV3 {
            let def = lexicon_dir.join("knowledge.kgraph");
            def.is_file().then_some(def)
        } else {
            None
        }
    }) {
        if let Ok(g) = KnowledgeGraph::open(&gp) {
            engine = engine.with_graph(g);
        }
    }
    if let Ok(eng) = EnglishAssist::load_from_dir(&lexicon_dir) {
        engine = engine.with_english(eng);
    }
    if let Some(rm_path) = rescore_model {
        let rescorer = LlamaRuntime::load(
            &dylib,
            &rm_path,
            LlamaConfig {
                n_ctx: 512,
                n_batch: 256,
                n_seq_max: 7,
                n_threads: threads,
                n_gpu_layers: gpu_layers,
                gpt2_pretokenizer_compat: compat,
            },
        )?;
        engine = engine.with_rescorer(rescorer);
    }

    if let Some(spec_path) = speculative_drafts {
        #[derive(Deserialize)]
        struct SpecRow {
            #[serde(default)]
            context: String,
            reading: String,
            spans: Vec<(usize, usize, String)>,
            expected: Vec<String>,
        }
        let file = std::fs::File::open(&spec_path).map_err(|e| e.to_string())?;
        let rows: Vec<SpecRow> = std::io::BufReader::new(file)
            .lines()
            .map_while(Result::ok)
            .filter(|l| !l.trim().is_empty())
            .map(|l| serde_json::from_str::<SpecRow>(&l).map_err(|e| e.to_string()))
            .collect::<Result<Vec<_>, _>>()?;

        // Baseline: standard Reading-Cursor Greedy (beam=1)
        engine.config.beam_width = 1;
        engine.config.mode = DecoderMode::ReadingCursorBeam;
        let mut base_times = Vec::with_capacity(rows.len());
        let mut base_hits = 0usize;
        let mut base_outputs = Vec::with_capacity(rows.len());
        for r in &rows {
            let res = engine.convert(&ConvertRequest {
                reading: r.reading.clone(),
                left_context: r.context.clone(),
                private: false,
                max_candidates: 1,
                budget_ms,
                allow_typos: false,
                ..Default::default()
            })?;
            base_times.push(res.elapsed_us);
            let top = res.candidates.first().map(|c| c.text.clone()).unwrap_or_default();
            if r.expected.iter().any(|e| e == &top) {
                base_hits += 1;
            }
            base_outputs.push(top);
        }

        // Speculative Lattice Decoding
        let mut spec_times = Vec::with_capacity(rows.len());
        let mut spec_hits = 0usize;
        let mut exact_parity = 0usize;
        let mut sum_forwards = 0usize;
        let mut sum_tokens = 0usize;
        let mut sum_accepted = 0usize;
        for (i, r) in rows.iter().enumerate() {
            let (out, us, fwds, toks, acc) = engine.convert_speculative_with_spans(
                &r.context,
                &r.reading,
                &r.spans,
                draft_window,
                budget_ms,
            )?;
            spec_times.push(us);
            sum_forwards += fwds;
            sum_tokens += toks;
            sum_accepted += acc;
            if r.expected.iter().any(|e| e == &out) {
                spec_hits += 1;
            }
            if out == base_outputs[i] {
                exact_parity += 1;
            }
        }
        let n = rows.len().max(1) as f64;
        let base_mean = base_times.iter().sum::<u64>() as f64 / n / 1000.0;
        let spec_mean = spec_times.iter().sum::<u64>() as f64 / n / 1000.0;
        let rep = json!({
            "n": rows.len(),
            "draft_window": draft_window,
            "threads": threads,
            "baseline_cursor_greedy": {
                "top1_pct": base_hits as f64 * 100.0 / n,
                "mean_ms": (base_mean * 10.0).round() / 10.0,
                "p50_ms": percentile_ms(base_times.clone(), 50),
                "p95_ms": percentile_ms(base_times, 95),
            },
            "speculative_lattice": {
                "top1_pct": spec_hits as f64 * 100.0 / n,
                "exact_parity_pct": exact_parity as f64 * 100.0 / n,
                "mean_ms": (spec_mean * 10.0).round() / 10.0,
                "p50_ms": percentile_ms(spec_times.clone(), 50),
                "p95_ms": percentile_ms(spec_times, 95),
                "speedup_mean": (base_mean / spec_mean.max(0.01) * 100.0).round() / 100.0,
                "avg_forwards_per_sent": (sum_forwards as f64 / n * 10.0).round() / 10.0,
                "avg_tokens_per_sent": (sum_tokens as f64 / n * 10.0).round() / 10.0,
                "draft_accept_rate_pct": (sum_accepted as f64 * 100.0 / sum_tokens.max(1) as f64 * 10.0).round() / 10.0,
            }
        });
        println!("{}", serde_json::to_string_pretty(&rep).unwrap());
        return Ok(());
    }

    if let (Some(in_path), Some(out_path)) = (batch_input, batch_output) {
        let file = std::fs::File::open(&in_path).map_err(|e| e.to_string())?;
        let reader = std::io::BufReader::new(file);
        let out_file = std::fs::File::create(&out_path).map_err(|e| e.to_string())?;
        let mut writer = std::io::BufWriter::new(out_file);
        let mut done = 0usize;
        let mut recall4 = 0usize;
        let mut top1_hits = 0usize;
        let t0 = std::time::Instant::now();
        for line in reader.lines() {
            let line = line.map_err(|e| e.to_string())?;
            if line.trim().is_empty() {
                continue;
            }
            let row: BatchRow = serde_json::from_str(&line).map_err(|e| e.to_string())?;
            let allow_typos_batch = args.iter().any(|a| a == "--allow-typos");
            let res = engine.convert(&ConvertRequest {
                reading: row.reading.clone(),
                left_context: row.context.clone(),
                private: false,
                max_candidates: 6,
                budget_ms,
                allow_typos: allow_typos_batch,
                ..Default::default()
            })?;
            let top4: Vec<_> = res.candidates.iter().take(4).collect();
            if !row.gold.is_empty() {
                if top4.first().is_some_and(|c| c.text == row.gold) {
                    top1_hits += 1;
                }
                if top4.iter().any(|c| c.text == row.gold) {
                    recall4 += 1;
                }
            }
            let out_row = json!({
                "id": row.id,
                "domain": row.domain,
                "context": row.context,
                "reading": row.reading,
                "gold": row.gold,
                "candidates": res.candidates.iter().take(6).collect::<Vec<_>>(),
            });
            serde_json::to_writer(&mut writer, &out_row).map_err(|e| e.to_string())?;
            writeln!(writer).map_err(|e| e.to_string())?;
            done += 1;
            if done.is_multiple_of(250) {
                let rate = done as f64 / t0.elapsed().as_secs_f64().max(1e-6);
                eprintln!(
                    "batch-dump: done={done} top1={:.1}% recall4={:.1}% ({:.1} items/s)",
                    top1_hits as f64 * 100.0 / done as f64,
                    recall4 as f64 * 100.0 / done as f64,
                    rate
                );
            }
        }
        writer.flush().map_err(|e| e.to_string())?;
        eprintln!(
            "batch-dump COMPLETE: done={done} top1={:.1}% recall4={:.1}% elapsed={:.1}s",
            top1_hits as f64 * 100.0 / done.max(1) as f64,
            recall4 as f64 * 100.0 / done.max(1) as f64,
            t0.elapsed().as_secs_f64()
        );
        return Ok(());
    }

    if args.iter().any(|a| a == "--repl") {
        eprintln!(
            "Kaeru v2 REPL ready (mode={mode:?}, RSS={:.1} MiB). Format: [context |] reading  (prefix with '?' for predict)",
            read_rss_mib().0
        );
        let stdin = std::io::stdin();
        let mut stdout = std::io::stdout();
        for line in stdin.lock().lines() {
            let line = line.map_err(|e| e.to_string())?;
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix('?') {
                let (ctx, pref) = rest.split_once('|').unwrap_or(("", rest));
                let res = engine.predict(&PredictRequest {
                    prefix_reading: pref.trim().into(),
                    left_context: ctx.trim().into(),
                    private: false,
                    limit: 8,
                    budget_ms,
                })?;
                writeln!(stdout, "PRED ({:.1}ms):", res.elapsed_us as f64 / 1000.0)
                    .map_err(|e| e.to_string())?;
                for (i, c) in res.candidates.iter().enumerate() {
                    writeln!(stdout, "  {}. {} [{} score={:.2}]", i + 1, c.text, c.source, c.score)
                        .map_err(|e| e.to_string())?;
                }
            } else {
                let (ctx, read) = trimmed.split_once('|').unwrap_or(("", trimmed));
                let res = engine.convert(&ConvertRequest {
                    reading: read.trim().into(),
                    left_context: ctx.trim().into(),
                    private: false,
                    max_candidates: 10,
                    budget_ms,
                    allow_typos: true,
                    ..Default::default()
                })?;
                writeln!(
                    stdout,
                    "CONV ({:.1}ms, blocked={}):",
                    res.elapsed_us as f64 / 1000.0,
                    res.hallucination_blocked
                )
                .map_err(|e| e.to_string())?;
                for (i, c) in res.candidates.iter().enumerate() {
                    writeln!(
                        stdout,
                        "  {}. {} [{} verified={} score={:.2}]",
                        i + 1,
                        c.text,
                        c.source,
                        c.reading_verified,
                        c.score
                    )
                    .map_err(|e| e.to_string())?;
                }
            }
            stdout.flush().map_err(|e| e.to_string())?;
        }
        return Ok(());
    }

    let run_ajimee = !args.iter().any(|a| a == "--skip-ajimee");
    let run_ext = !args.iter().any(|a| a == "--skip-extended");
    let run_rank20 = !args.iter().any(|a| a == "--skip-rank20");

    // 1. AJIMEE 200 evaluation (with fine-grained CER, Kanji F1, length buckets, & full per-case log)
    let mut ajimee_hits = 0usize;
    let mut ajimee_ctx_hits = 0usize;
    let mut ajimee_ctx_tot = 0usize;
    let mut ajimee_noctx_hits = 0usize;
    let mut ajimee_noctx_tot = 0usize;
    let mut ajimee_top3 = 0usize;
    let mut ajimee_top5 = 0usize;
    let mut ajimee_unverified = 0usize;
    let mut ajimee_times: Vec<u64> = Vec::new();
    let mut ajimee_total = 0usize;
    let mut ajimee_misses: Vec<serde_json::Value> = Vec::new();
    let mut ajimee_all_cases: Vec<serde_json::Value> = Vec::new();
    let mut ajimee_ed_sum = 0usize;
    let mut ajimee_ref_chars = 0usize;
    let mut ajimee_t3_ed_sum = 0usize;
    let mut ajimee_t3_ref_chars = 0usize;
    let mut ajimee_kanji_match = 0usize;
    let mut ajimee_kanji_pred = 0usize;
    let mut ajimee_kanji_gold = 0usize;
    // Length buckets by reading char len: 0=short(<=10), 1=mid(11..=25), 2=long(>25)
    let mut len_n = [0usize; 3];
    let mut len_h1 = [0usize; 3];
    let mut len_ed = [0usize; 3];
    let mut len_ref = [0usize; 3];

    if run_ajimee && Path::new("benchmarks/ajimee_bench_v1.json").is_file() {
        let items: Vec<AjimeeItem> = serde_json::from_str(
            &std::fs::read_to_string("benchmarks/ajimee_bench_v1.json").map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        for item in items.into_iter().take(ajimee_limit) {
            ajimee_total += 1;
            let res = engine.convert(&ConvertRequest {
                reading: item.input.clone(),
                left_context: item.context_text.clone(),
                private: false,
                max_candidates: 10,
                budget_ms,
                allow_typos: false,
                ..Default::default()
            })?;
            ajimee_times.push(res.elapsed_us);
            if dump_beams_path.is_some() {
                dumped_beams.push(json!({
                    "suite": "ajimee",
                    "id": item.index,
                    "context": item.context_text,
                    "reading": item.input,
                    "expected": item.expected_output,
                    "candidates": res.candidates.iter().take(6).collect::<Vec<_>>(),
                }));
            }
            let top1 = res.candidates.first().map(|c| c.text.as_str()).unwrap_or("");
            if res.candidates.first().is_some_and(|c| !c.reading_verified) {
                ajimee_unverified += 1;
            }
            let hit1 = item.expected_output.iter().any(|e| e == top1);
            let hit3 = res
                .candidates
                .iter()
                .take(3)
                .any(|c| item.expected_output.iter().any(|e| e == &c.text));
            let hit5 = res
                .candidates
                .iter()
                .take(5)
                .any(|c| item.expected_output.iter().any(|e| e == &c.text));

            let (ed1, ref1, best_gold) = best_cer_against(top1, &item.expected_output);
            ajimee_ed_sum += ed1;
            ajimee_ref_chars += ref1;
            let (km, kp, kg) = kanji_lcs_counts(top1, best_gold);
            ajimee_kanji_match += km;
            ajimee_kanji_pred += kp;
            ajimee_kanji_gold += kg;

            let (mut best_t3_ed, mut best_t3_ref) = (ed1, ref1);
            for cand in res.candidates.iter().take(3) {
                let (ed_c, ref_c, _) = best_cer_against(&cand.text, &item.expected_output);
                if ed_c * best_t3_ref < best_t3_ed * ref_c {
                    best_t3_ed = ed_c;
                    best_t3_ref = ref_c;
                }
            }
            ajimee_t3_ed_sum += best_t3_ed;
            ajimee_t3_ref_chars += best_t3_ref;

            let rlen = item.input.chars().count();
            let bkt = if rlen <= 10 {
                0
            } else if rlen <= 25 {
                1
            } else {
                2
            };
            len_n[bkt] += 1;
            if hit1 {
                len_h1[bkt] += 1;
            }
            len_ed[bkt] += ed1;
            len_ref[bkt] += ref1;

            let case_cer = ((ed1 as f64 * 100.0) / ref1.max(1) as f64 * 10.0).round() / 10.0;
            ajimee_all_cases.push(json!({
                "i": item.index,
                "h1": hit1,
                "h3": hit3,
                "cer": case_cer,
                "p": top1,
                "g": best_gold,
            }));

            if hit1 {
                ajimee_hits += 1;
            } else if ajimee_misses.len() < 15 {
                ajimee_misses.push(json!({
                    "index": item.index,
                    "reading": item.input,
                    "pred": top1,
                    "gold": item.expected_output[0],
                }));
            }
            if hit3 {
                ajimee_top3 += 1;
            }
            if hit5 {
                ajimee_top5 += 1;
            }
            if !item.context_text.is_empty() {
                ajimee_ctx_tot += 1;
                if hit1 {
                    ajimee_ctx_hits += 1;
                }
            } else {
                ajimee_noctx_tot += 1;
                if hit1 {
                    ajimee_noctx_hits += 1;
                }
            }
        }
    }

    // 2. Extended multi-domain + typo + hallucination + prediction suite
    let mut ext_report = json!({});
    if run_ext && Path::new("benchmarks/cases_v2_extended.json").is_file() {
        let ext: ExtendedBench = serde_json::from_str(
            &std::fs::read_to_string("benchmarks/cases_v2_extended.json")
                .map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;

        let mut eval_group = |cases: &[ExtendedCase], allow_typos: bool| -> Result<serde_json::Value, String> {
            let mut hits = 0usize;
            let mut top3 = 0usize;
            let mut violations = 0usize;
            let mut blocked_sum = 0usize;
            let mut ed_sum = 0usize;
            let mut ref_sum = 0usize;
            let mut times = Vec::new();
            let mut samples = Vec::new();
            for c in cases {
                let res = engine.convert(&ConvertRequest {
                    reading: c.reading.clone(),
                    left_context: c.context.clone(),
                    private: false,
                    max_candidates: 10,
                    budget_ms,
                    allow_typos,
                    ..Default::default()
                })?;
                times.push(res.elapsed_us);
                blocked_sum += res.hallucination_blocked;
                let top1 = res.candidates.first().map(|x| x.text.as_str()).unwrap_or("");
                let (ed, rlen, _) = best_cer_against(top1, &c.expected);
                ed_sum += ed;
                ref_sum += rlen;
                let h1 = c.expected.iter().any(|e| e == top1);
                let h3 = res
                    .candidates
                    .iter()
                    .take(3)
                    .any(|x| c.expected.iter().any(|e| e == &x.text));
                let bad_forbid = c.forbidden.iter().any(|f| f == top1);
                let bad_sub = c.must_not_contain.iter().any(|m| top1.contains(m));
                let unverified = res.candidates.first().is_some_and(|x| !x.reading_verified);
                if bad_forbid || bad_sub || unverified {
                    violations += 1;
                }
                if h1 {
                    hits += 1;
                } else if samples.len() < 8 {
                    samples.push(json!({"id": c.id, "reading": c.reading, "pred": top1, "gold": c.expected[0], "verified": !unverified}));
                }
                if h3 {
                    top3 += 1;
                }
            }
            let n = cases.len().max(1);
            let cer_pct = if ref_sum > 0 { (ed_sum as f64 * 100.0) / ref_sum as f64 } else { 0.0 };
            let char_acc_pct = (100.0 - cer_pct).max(0.0);
            Ok(json!({
                "n": cases.len(),
                "top1_pct": (hits as f64 * 100.0) / n as f64,
                "top3_pct": (top3 as f64 * 100.0) / n as f64,
                "cer_pct": (cer_pct * 100.0).round() / 100.0,
                "char_acc_pct": (char_acc_pct * 100.0).round() / 100.0,
                "violation_count": violations,
                "violation_pct": (violations as f64 * 100.0) / n as f64,
                "blocked_tokens": blocked_sum,
                "p50_ms": percentile_ms(times.clone(), 50),
                "p95_ms": percentile_ms(times, 95),
                "misses": samples,
            }))
        };

        let col = eval_group(&ext.colloquial, true)?;
        let tb = eval_group(&ext.tech_business, true)?;
        let pm = eval_group(&ext.proper_modern, true)?;
        let tp = eval_group(&ext.typo_positive, true)?;
        let tn = eval_group(&ext.typo_negative_guard, true)?;
        let hp = eval_group(&ext.hallucination_probe, true)?;

        // Prediction eval
        let mut pred_top1 = 0usize;
        let mut pred_top3 = 0usize;
        let mut pred_times = Vec::new();
        for pc in &ext.prediction {
            let res = engine.predict(&PredictRequest {
                prefix_reading: pc.prefix_reading.clone(),
                left_context: pc.context.clone(),
                private: false,
                limit: 8,
                budget_ms,
            })?;
            pred_times.push(res.elapsed_us);
            let t1 = res.candidates.first().map(|c| c.text.as_str()).unwrap_or("");
            if pc.expected_any.iter().any(|e| e == t1) {
                pred_top1 += 1;
            }
            if res
                .candidates
                .iter()
                .take(3)
                .any(|c| pc.expected_any.iter().any(|e| e == &c.text))
            {
                pred_top3 += 1;
            }
        }
        let pn = ext.prediction.len().max(1);
        ext_report = json!({
            "colloquial": col,
            "tech_business": tb,
            "proper_modern": pm,
            "typo_positive": tp,
            "typo_negative_guard": tn,
            "hallucination_probe": hp,
            "prediction": {
                "n": ext.prediction.len(),
                "top1_pct": (pred_top1 as f64 * 100.0) / pn as f64,
                "top3_pct": (pred_top3 as f64 * 100.0) / pn as f64,
                "p50_ms": percentile_ms(pred_times.clone(), 50),
                "p95_ms": percentile_ms(pred_times, 95),
            }
        });
    }

    // 3. Rank20 candidate quality probe
    let mut rank20_report = json!({});
    if run_rank20 && Path::new("benchmarks/candidate_ranking_cases.json").is_file() {
        let cases: Vec<Rank20Case> = serde_json::from_str(
            &std::fs::read_to_string("benchmarks/candidate_ranking_cases.json")
                .map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        let mut top1_hits = 0usize;
        let mut clean_top23 = 0usize;
        let mut times = Vec::new();
        let mut details = Vec::new();
        for c in &cases {
            let mut ctx = c.history.join("");
            ctx.push_str(&c.before);
            let res = engine.convert(&ConvertRequest {
                reading: c.reading.clone(),
                left_context: ctx,
                private: false,
                max_candidates: 8,
                budget_ms,
                allow_typos: true,
                ..Default::default()
            })?;
            times.push(res.elapsed_us);
            let top1 = res.candidates.first().map(|x| x.text.as_str()).unwrap_or("");
            let hit = top1 == c.primary_gold;
            if hit {
                top1_hits += 1;
            }
            let top23: Vec<&str> = res
                .candidates
                .iter()
                .skip(1)
                .take(2)
                .map(|x| x.text.as_str())
                .collect();
            let has_wrong = top23
                .iter()
                .any(|t| c.wrong_homophones.iter().any(|w| w == t));
            let has_pref = top23
                .iter()
                .any(|t| c.preferred_variants.iter().any(|p| p == t));
            if hit && has_pref && !has_wrong {
                clean_top23 += 1;
            }
            if !hit {
                details.push(json!({"id": c.id, "pred": top1, "gold": c.primary_gold, "top3": res.candidates.iter().take(3).map(|x| &x.text).collect::<Vec<_>>()}));
            }
        }
        let n = cases.len().max(1);
        rank20_report = json!({
            "n": cases.len(),
            "top1_pct": (top1_hits as f64 * 100.0) / n as f64,
            "clean_top23_count": clean_top23,
            "clean_top23_pct": (clean_top23 as f64 * 100.0) / n as f64,
            "p50_ms": percentile_ms(times.clone(), 50),
            "p95_ms": percentile_ms(times, 95),
            "misses": details,
        });
    }

    // 4. Optional Bilingual JP+EN benchmark (runs for both ZenzV3+EnglishAssist and KaeruCoreV3!)
    let mut bilingual_report = json!({});
    if matches!(prompt_format, PromptFormat::KaeruCoreV3 | PromptFormat::ZenzV3)
        && Path::new("benchmarks/cases_v7_bilingual.json").is_file()
    {
        let bi: BilingualBench = serde_json::from_str(
            &std::fs::read_to_string("benchmarks/cases_v7_bilingual.json")
                .map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;

        // 4a. English-in-Japanese tech words (`ぎっとはぶでかんりしている` -> `GitHubで管理している`)
        let mut ej_hits = 0usize;
        let mut ej_t3 = 0usize;
        let mut ej_misses = Vec::new();
        for c in &bi.en_in_jp {
            let res = engine.convert(&ConvertRequest {
                reading: c.reading.clone(),
                left_context: c.context.clone(),
                private: false,
                max_candidates: 8,
                budget_ms,
                allow_typos: true,
                ..Default::default()
            })?;
            let top1 = res.candidates.first().map(|x| x.text.as_str()).unwrap_or("");
            if c.expected.iter().any(|e| e == top1) {
                ej_hits += 1;
            } else if ej_misses.len() < 8 {
                ej_misses.push(json!({"id": c.id, "pred": top1, "gold": c.expected[0]}));
            }
            if res
                .candidates
                .iter()
                .take(3)
                .any(|x| c.expected.iter().any(|e| e == &x.text))
            {
                ej_t3 += 1;
            }
        }

        // 4b. English spell-correction (`teh documnetation` -> `the documentation`)
        let mut es_hits = 0usize;
        let mut es_misses = Vec::new();
        for c in &bi.en_spell {
            let pred = engine.assist_english(&c.context, &c.input, 16, budget_ms)?;
            if c.expected.iter().any(|e| e.eq_ignore_ascii_case(&pred)) {
                es_hits += 1;
            } else if es_misses.len() < 8 {
                es_misses.push(json!({"id": c.id, "in": c.input, "pred": pred, "gold": c.expected[0]}));
            }
        }

        // 4c. English contextual word completion (`Thank you very` + `mu` -> `much`)
        let mut ep_hits = 0usize;
        for c in &bi.en_predict {
            let pred = engine.assist_english(&c.context, &c.prefix, 6, budget_ms)?;
            let first_word = pred.split_whitespace().next().unwrap_or("");
            if c.expected_any
                .iter()
                .any(|e| e.eq_ignore_ascii_case(first_word))
            {
                ep_hits += 1;
            }
        }

        bilingual_report = json!({
            "en_in_jp": {
                "n": bi.en_in_jp.len(),
                "top1_pct": (ej_hits as f64 * 100.0) / bi.en_in_jp.len().max(1) as f64,
                "top3_pct": (ej_t3 as f64 * 100.0) / bi.en_in_jp.len().max(1) as f64,
                "misses": ej_misses,
            },
            "en_spell": {
                "n": bi.en_spell.len(),
                "top1_pct": (es_hits as f64 * 100.0) / bi.en_spell.len().max(1) as f64,
                "misses": es_misses,
            },
            "en_predict": {
                "n": bi.en_predict.len(),
                "top1_pct": (ep_hits as f64 * 100.0) / bi.en_predict.len().max(1) as f64,
            }
        });
    }

    if let Some(dp) = dump_beams_path {
        std::fs::write(
            &dp,
            serde_json::to_string_pretty(&dumped_beams).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
    }
    let (rss, anon, file) = read_rss_mib();
    let aj_cer = if ajimee_ref_chars > 0 {
        (ajimee_ed_sum as f64 * 100.0) / ajimee_ref_chars as f64
    } else {
        0.0
    };
    let aj_char_acc = (100.0 - aj_cer).max(0.0);
    let aj_t3_cer = if ajimee_t3_ref_chars > 0 {
        (ajimee_t3_ed_sum as f64 * 100.0) / ajimee_t3_ref_chars as f64
    } else {
        0.0
    };
    let aj_t3_char_acc = (100.0 - aj_t3_cer).max(0.0);
    let kanji_prec = if ajimee_kanji_pred > 0 {
        (ajimee_kanji_match as f64 * 100.0) / ajimee_kanji_pred as f64
    } else {
        0.0
    };
    let kanji_rec = if ajimee_kanji_gold > 0 {
        (ajimee_kanji_match as f64 * 100.0) / ajimee_kanji_gold as f64
    } else {
        0.0
    };
    let kanji_f1 = if kanji_prec + kanji_rec > 0.0 {
        2.0 * kanji_prec * kanji_rec / (kanji_prec + kanji_rec)
    } else {
        0.0
    };
    let bucket_json = |i: usize| -> serde_json::Value {
        let top1 = if len_n[i] > 0 { (len_h1[i] as f64 * 100.0) / len_n[i] as f64 } else { 0.0 };
        let cer = if len_ref[i] > 0 { (len_ed[i] as f64 * 100.0) / len_ref[i] as f64 } else { 0.0 };
        json!({
            "n": len_n[i],
            "top1_pct": (top1 * 100.0).round() / 100.0,
            "char_acc_pct": ((100.0 - cer).max(0.0) * 100.0).round() / 100.0,
        })
    };
    let report = json!({
        "mode": mode,
        "prompt_format": prompt_format,
        "model": model.display().to_string(),
        "beam_width": beam_width,
        "threads": threads,
        "gpu_layers": gpu_layers,
        "memory_mib": {
            "vm_rss": (rss * 10.0).round() / 10.0,
            "rss_anon": (anon * 10.0).round() / 10.0,
            "rss_file": (file * 10.0).round() / 10.0,
        },
        "ajimee": {
            "n": ajimee_total,
            "top1_pct": if ajimee_total > 0 { (ajimee_hits as f64 * 100.0) / ajimee_total as f64 } else { 0.0 },
            "top3_pct": if ajimee_total > 0 { (ajimee_top3 as f64 * 100.0) / ajimee_total as f64 } else { 0.0 },
            "top5_pct": if ajimee_total > 0 { (ajimee_top5 as f64 * 100.0) / ajimee_total as f64 } else { 0.0 },
            "cer_pct": (aj_cer * 100.0).round() / 100.0,
            "char_acc_pct": (aj_char_acc * 100.0).round() / 100.0,
            "top3_char_acc_pct": (aj_t3_char_acc * 100.0).round() / 100.0,
            "kanji_prec_pct": (kanji_prec * 100.0).round() / 100.0,
            "kanji_rec_pct": (kanji_rec * 100.0).round() / 100.0,
            "kanji_f1_pct": (kanji_f1 * 100.0).round() / 100.0,
            "length_buckets": {
                "short_le10": bucket_json(0),
                "mid_11_25": bucket_json(1),
                "long_gt25": bucket_json(2),
            },
            "with_ctx_pct": if ajimee_ctx_tot > 0 { (ajimee_ctx_hits as f64 * 100.0) / ajimee_ctx_tot as f64 } else { 0.0 },
            "no_ctx_pct": if ajimee_noctx_tot > 0 { (ajimee_noctx_hits as f64 * 100.0) / ajimee_noctx_tot as f64 } else { 0.0 },
            "unverified_top1": ajimee_unverified,
            "p50_ms": percentile_ms(ajimee_times.clone(), 50),
            "p95_ms": percentile_ms(ajimee_times, 95),
            "sample_misses": ajimee_misses,
            "cases": ajimee_all_cases,
        },
        "extended": ext_report,
        "rank20": rank20_report,
        "bilingual": bilingual_report,
    });
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
    Ok(())
}
