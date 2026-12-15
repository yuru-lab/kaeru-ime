use kaeru_ime::dictionary::Dictionary;
use kaeru_ime::engine::Engine;
use kaeru_ime::model::{DemoReranker, LlamaCppReranker, Reranker};
use kaeru_ime::onnx_reranker::{
    OnnxCrossEncoderReranker, SharedDecisionGateConfig, SharedDecisionOnnxReranker,
};
use kaeru_ime::resident::ResidentZenz;
use kaeru_ime::{InputKind, Request};
use serde_json::json;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn emit_json<T: serde::Serialize>(value: &T) -> Result<(), String> {
    let mut output = std::io::stdout().lock();
    serde_json::to_writer(&mut output, value).map_err(|e| e.to_string())?;
    writeln!(output)
        .and_then(|_| output.flush())
        .map_err(|e| e.to_string())
}

fn help() {
    println!(
        "kaeru-ime 0.1.0 • Local-first Japanese/Bilingual AI IME (Pure Rust FSM core)\n\n\
  kaeru-ime ibus       --v2-model MODEL.gguf --v2-lexicon-dir DIR --v2-llama-dylib LIB\n\
  kaeru-ime tsf-server --v2-model MODEL.gguf --v2-lexicon-dir DIR --v2-llama-dylib LIB\n\
  kaeru-ime ibus-stdio [--v2-model ... | --demo-rules]\n\
  kaeru-ime ibus-xml   [--exec COMMAND]\n\
  kaeru-ime convert    [--demo-rules] < request.json\n\
  kaeru-ime jsonl      [--dictionary file.tsv] < requests.jsonl\n\
  kaeru-ime bench\n\n\
All inference runs 100% locally. No network telemetry."
    );
}

const ENGINE_VALUES: &[&str] = &[
    "--dictionary",
    "--llama-cli",
    "--resident-worker",
    "--model",
    "--onnx-model",
    "--onnx-tokenizer",
    "--onnx-dylib",
    "--decision-onnx-model",
    "--decision-feature-stats",
    "--decision-candidate-limit",
    "--decision-min-margin",
    "--decision-refine-segments",
    "--decision-refine-top-m",
    "--v2-llama-dylib",
    "--v2-model",
    "--v2-lexicon-dir",
    "--v2-rescore-model",
    "--v2-beam-width",
    "--v2-rescore-alpha",
    "--v2-rescore-skip-margin",
    "--v2-self-rescore-alpha",
    "--v2-prompt-format",
    "--v2-threads",
    "--v2-gpu-layers",
    "--budget-ms",
];
const ENGINE_FLAGS: &[&str] = &[
    "--demo-rules",
    "--zenz",
    "--zenz-tokenizer-compat",
    "--no-legacy-rules",
    "--hybrid",
    "--zenz-verified",
];

// Reject unknown/legacy positional arguments without echoing potentially private text.
fn validate_options(
    args: &[String],
    start: usize,
    values: &[&str],
    flags: &[&str],
) -> Result<(), String> {
    let mut seen = std::collections::HashSet::new();
    let mut index = start;
    while index < args.len() {
        let option = args[index].as_str();
        if option == "--context" || option.starts_with("--context=") {
            return Err("typed context arguments are not accepted; use stdin".into());
        }
        if !seen.insert(option) {
            return Err("duplicate option".into());
        }
        if values.contains(&option) {
            if args.get(index + 1).is_none_or(|s| s.starts_with("--")) {
                return Err("option requires a value".into());
            }
            index += 2;
        } else if flags.contains(&option) {
            index += 1;
        } else {
            return Err("unknown option or positional input; typed inputs must use stdin".into());
        }
    }
    Ok(())
}

fn validate_engine_options(
    args: &[String],
    start: usize,
    values: &[&str],
    flags: &[&str],
) -> Result<(), String> {
    let values: Vec<&str> = ENGINE_VALUES.iter().chain(values).copied().collect();
    let flags: Vec<&str> = ENGINE_FLAGS.iter().chain(flags).copied().collect();
    validate_options(args, start, &values, &flags)
}

fn budget(args: &[String], key: &str) -> Result<Duration, String> {
    let ms = val(args, key)
        .unwrap_or("30")
        .parse::<u64>()
        .map_err(|_| "invalid budget")?;
    if !(1..=10000).contains(&ms) {
        return Err("budget must be 1..10000 ms".into());
    }
    Ok(Duration::from_millis(ms))
}

fn read_stdin(max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    std::io::stdin()
        .lock()
        .take((max_bytes + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| "could not read stdin")?;
    if bytes.len() > max_bytes {
        return Err("stdin input exceeds byte limit".into());
    }
    Ok(bytes)
}

fn val<'a>(args: &'a [String], key: &str) -> Option<&'a str> {
    args.iter()
        .position(|v| v == key)
        .and_then(|i| args.get(i + 1))
        .map(String::as_str)
}
fn make_v2_engine(
    args: &[String],
) -> Result<Option<kaeru_engine::ConversionEngine<kaeru_engine::VocabTrie>>, String> {
    let Some(model_path) = val(args, "--v2-model") else {
        return Ok(None);
    };
    let default_dylib = if cfg!(windows) {
        if Path::new(".experiments/llama-build-v2/bin/Release/llama.dll").is_file() {
            ".experiments/llama-build-v2/bin/Release/llama.dll"
        } else {
            ".experiments/llama-build-v2/bin/llama.dll"
        }
    } else if cfg!(target_os = "macos") {
        ".experiments/llama-build-v2/bin/libllama.dylib"
    } else {
        ".experiments/llama-build-v2/bin/libllama.so"
    };
    let dylib = Path::new(val(args, "--v2-llama-dylib").unwrap_or(default_dylib));
    let lex_dir =
        Path::new(val(args, "--v2-lexicon-dir").unwrap_or(".experiments/v2-assets/lexicon"));
    let beam_width = val(args, "--v2-beam-width")
        .unwrap_or("1")
        .parse::<usize>()
        .map_err(|_| "invalid --v2-beam-width")?;
    let threads = val(args, "--v2-threads")
        .unwrap_or("4")
        .parse::<i32>()
        .map_err(|_| "invalid --v2-threads")?;
    let gpu_layers = val(args, "--v2-gpu-layers")
        .unwrap_or("0")
        .parse::<i32>()
        .map_err(|_| "invalid --v2-gpu-layers")?;
    let rescore_alpha = val(args, "--v2-rescore-alpha")
        .unwrap_or("0.25")
        .parse::<f32>()
        .map_err(|_| "invalid --v2-rescore-alpha")?;
    let prompt_format = match val(args, "--v2-prompt-format").unwrap_or("zenz") {
        "zenz" => kaeru_engine::PromptFormat::ZenzV3,
        "kaeru-core" | "kaeru_core_v1" => kaeru_engine::PromptFormat::KaeruCoreV1,
        "kaeru-core-v2" | "kaeru_core_v2" => kaeru_engine::PromptFormat::KaeruCoreV2,
        "kaeru-core-v3" | "kaeru_core_v3" => kaeru_engine::PromptFormat::KaeruCoreV3,
        other => return Err(format!("invalid --v2-prompt-format: {other}")),
    };
    let default_skip_margin = if prompt_format == kaeru_engine::PromptFormat::KaeruCoreV3 {
        "5.0"
    } else {
        "3.5"
    };
    let rescore_skip_margin = val(args, "--v2-rescore-skip-margin")
        .unwrap_or(default_skip_margin)
        .parse::<f32>()
        .map_err(|_| "invalid --v2-rescore-skip-margin")?;
    let explicit_self_alpha = val(args, "--v2-self-rescore-alpha")
        .map(|s| {
            s.parse::<f32>()
                .map_err(|_| "invalid --v2-self-rescore-alpha")
        })
        .transpose()?;
    let gpt2_compat = prompt_format == kaeru_engine::PromptFormat::ZenzV3;

    let kanji = kaeru_engine::KanjiReadingsTable::open(&lex_dir.join("kanji_readings.klex"))?;
    let vocab = kaeru_engine::VocabTrie::open(&lex_dir.join("vocab_trie.klex"))?;
    let llama = kaeru_engine::LlamaRuntime::load(
        dylib,
        Path::new(model_path),
        kaeru_engine::LlamaConfig {
            n_ctx: 512,
            n_batch: 192,
            n_seq_max: (beam_width * 2 + 2).max(10) as u32,
            n_threads: threads,
            n_gpu_layers: gpu_layers,
            gpt2_pretokenizer_compat: gpt2_compat,
        },
    )?;
    let self_rescore_alpha = explicit_self_alpha.unwrap_or_else(|| {
        if prompt_format == kaeru_engine::PromptFormat::KaeruCoreV3 {
            0.85
        } else if llama.is_kaeru_v2() {
            0.35
        } else {
            0.0
        }
    });
    let mut engine = kaeru_engine::ConversionEngine::new(
        llama,
        kanji,
        vocab,
        kaeru_engine::PersonalIndex::new(1000),
        kaeru_engine::EngineConfig {
            mode: kaeru_engine::DecoderMode::ReadingCursorBeam,
            prompt_format,
            beam_width,
            rescore_alpha,
            rescore_skip_margin,
            self_rescore_alpha,
            ..kaeru_engine::EngineConfig::default()
        },
    );
    if matches!(
        prompt_format,
        kaeru_engine::PromptFormat::ZenzV3 | kaeru_engine::PromptFormat::KaeruCoreV3
    ) {
        let gpath = lex_dir.join("knowledge.kgraph");
        if gpath.is_file() {
            if let Ok(g) = kaeru_engine::KnowledgeGraph::open(&gpath) {
                engine = engine.with_graph(g);
            }
        }
    }
    if let Ok(eng) = kaeru_engine::EnglishAssist::load_from_dir(lex_dir) {
        engine = engine.with_english(eng);
    }
    if let Some(rm) = val(args, "--v2-rescore-model") {
        let rm_cfg = kaeru_engine::LlamaConfig {
            n_ctx: 256,
            n_batch: 128,
            n_seq_max: 5,
            n_threads: threads,
            n_gpu_layers: gpu_layers,
            gpt2_pretokenizer_compat: false,
        };
        let rescorer = kaeru_engine::LlamaRuntime::load(dylib, Path::new(rm), rm_cfg.clone())?;
        engine = engine.with_rescorer_spec(rescorer, dylib.to_path_buf(), PathBuf::from(rm), rm_cfg);
    }
    Ok(Some(engine))
}

fn make_engine(args: &[String]) -> Result<Engine, String> {
    let mut dict = Dictionary::demo();
    if let Some(path) = val(args, "--dictionary") {
        eprintln!(
            "Imported {} user dictionary rows",
            dict.import_mozc(Path::new(path))?
        );
    }
    let resident = val(args, "--resident-worker");
    let cli = val(args, "--llama-cli");
    let onnx_model = val(args, "--onnx-model");
    let onnx_tokenizer = val(args, "--onnx-tokenizer");
    let onnx_dylib = val(args, "--onnx-dylib");
    let decision_onnx_model = val(args, "--decision-onnx-model");
    let decision_feature_stats = val(args, "--decision-feature-stats");
    let demo = args.iter().any(|a| a == "--demo-rules");
    let zenz = args.iter().any(|a| a == "--zenz");
    let compat = args.iter().any(|a| a == "--zenz-tokenizer-compat");
    if onnx_model.is_some() && onnx_tokenizer.is_none() {
        return Err("--onnx-model requires --onnx-tokenizer".into());
    }
    if decision_onnx_model.is_some()
        && (onnx_tokenizer.is_none() || decision_feature_stats.is_none())
    {
        return Err(
            "--decision-onnx-model requires --onnx-tokenizer and --decision-feature-stats".into(),
        );
    }
    if onnx_model.is_none() && decision_onnx_model.is_none() && onnx_tokenizer.is_some() {
        return Err("--onnx-tokenizer requires --onnx-model or --decision-onnx-model".into());
    }
    let hybrid = args.iter().any(|a| a == "--hybrid");
    let verified = args.iter().any(|a| a == "--zenz-verified");
    if verified
        && (resident.is_none()
            || onnx_model.is_some()
            || decision_onnx_model.is_some()
            || cli.is_some()
            || demo
            || hybrid)
    {
        return Err("--zenz-verified requires one resident Zenz worker and Mozc, without another model adapter".into());
    }
    if hybrid
        && (resident.is_none()
            || onnx_model.is_none()
            || decision_onnx_model.is_some()
            || cli.is_some()
            || demo)
    {
        return Err("--hybrid requires a resident Zenz worker and ONNX reranker".into());
    }
    if !hybrid
        && u8::from(resident.is_some())
            + u8::from(cli.is_some())
            + u8::from(onnx_model.is_some())
            + u8::from(decision_onnx_model.is_some())
            + u8::from(demo)
            > 1
    {
        return Err(
            "choose one model adapter: resident worker, llama CLI, ONNX reranker, shared-decision ONNX, or demo rules"
                .into(),
        );
    }
    if val(args, "--model").is_some() && resident.is_none() && cli.is_none() {
        return Err("--model requires --resident-worker or --llama-cli".into());
    }
    if zenz && cli.is_none() && resident.is_none() {
        return Err("--zenz requires a local model adapter".into());
    }
    if compat {
        if resident.is_none() && !(cli.is_some() && zenz) {
            return Err(
                "--zenz-tokenizer-compat requires --resident-worker or --llama-cli with --zenz"
                    .into(),
            );
        }
        eprintln!("EXPERIMENT: overriding GGUF pre-tokenizer to gpt-2. Tokenizer equivalence is not fully certified.");
    }
    let budget = budget(args, "--budget-ms")?;
    let model: Option<Box<dyn Reranker>> = if verified {
        Some(Box::new(kaeru_ime::resident::VerifiedZenzReranker {
            draft: ResidentZenz::new(
                Path::new(resident.unwrap()),
                Path::new(val(args, "--model").ok_or("--model is required")?),
                compat,
            )?,
            verifier: kaeru_ime::resident::MozcWorker::new(
                Path::new(
                    val(args, "--mozc-worker").ok_or("--zenz-verified requires --mozc-worker")?,
                ),
                Path::new(val(args, "--mozc-data").ok_or("--zenz-verified requires --mozc-data")?),
                Path::new(".experiments/verified-zenz-profiles"),
            )?,
        }))
    } else if hybrid {
        Some(Box::new(kaeru_ime::onnx_reranker::HybridReranker {
            verifier: kaeru_ime::resident::MozcWorker::new(
                Path::new(val(args, "--mozc-worker").ok_or("--hybrid requires --mozc-worker")?),
                Path::new(val(args, "--mozc-data").ok_or("--hybrid requires --mozc-data")?),
                Path::new(".experiments/hybrid-verifier-profiles"),
            )?,
            draft: ResidentZenz::new(
                Path::new(resident.unwrap()),
                Path::new(val(args, "--model").ok_or("--model is required")?),
                compat,
            )?,
            judge: OnnxCrossEncoderReranker::new(
                Path::new(onnx_model.unwrap()),
                Path::new(onnx_tokenizer.unwrap()),
                onnx_dylib.map(Path::new),
            )?,
        }))
    } else if let (Some(dm), Some(ot), Some(fs)) =
        (decision_onnx_model, onnx_tokenizer, decision_feature_stats)
    {
        let mut gate = SharedDecisionGateConfig::default();
        if let Some(lim) = val(args, "--decision-candidate-limit") {
            gate.max_candidates = lim
                .parse::<usize>()
                .map_err(|_| "invalid --decision-candidate-limit")?;
        }
        if let Some(margin) = val(args, "--decision-min-margin") {
            gate.min_margin = margin
                .parse::<f32>()
                .map_err(|_| "invalid --decision-min-margin")?;
        }
        if let Some(refine) = val(args, "--decision-refine-segments") {
            gate.refine_segments = refine
                .parse::<usize>()
                .map_err(|_| "invalid --decision-refine-segments")?;
        }
        if let Some(top_m) = val(args, "--decision-refine-top-m") {
            gate.refine_top_m = top_m
                .parse::<usize>()
                .map_err(|_| "invalid --decision-refine-top-m")?;
        }
        Some(Box::new(SharedDecisionOnnxReranker::new(
            Path::new(dm),
            Path::new(ot),
            Path::new(fs),
            onnx_dylib.map(Path::new),
            gate,
        )?))
    } else if let (Some(om), Some(ot)) = (onnx_model, onnx_tokenizer) {
        Some(Box::new(OnnxCrossEncoderReranker::new(
            Path::new(om),
            Path::new(ot),
            onnx_dylib.map(Path::new),
        )?))
    } else if let Some(worker) = resident {
        Some(Box::new(ResidentZenz::new(
            Path::new(worker),
            Path::new(val(args, "--model").ok_or("--model is required")?),
            compat,
        )?))
    } else if let Some(cli) = cli {
        let model = Path::new(val(args, "--model").ok_or("--model is required")?);
        Some(Box::new(if args.iter().any(|a| a == "--zenz") {
            LlamaCppReranker::zenz(
                Path::new(cli),
                model,
                args.iter().any(|a| a == "--zenz-tokenizer-compat"),
            )?
        } else {
            LlamaCppReranker::new(Path::new(cli), model)?
        }))
    } else if args.iter().any(|a| a == "--demo-rules") {
        Some(Box::new(DemoReranker {
            delay: Duration::from_millis(2),
        }))
    } else {
        None
    };
    Ok(Engine::new(dict, model, budget))
}
fn percentile(values: &mut [u128], p: usize) -> u128 {
    values.sort_unstable();
    values[(values.len() - 1) * p / 100]
}
fn bench() -> Result<(), String> {
    let corpus = [
        "はし",
        "あめ",
        "きしゃ",
        "にほんご",
        "きょうははれ",
        "しりょうをさくせいする",
        "みとうろく",
        "かんじ",
        "かいとう",
        "こうえん",
    ];
    let mut engine = Engine::new(Dictionary::demo(), None, Duration::from_millis(30));
    let mut timings = Vec::with_capacity(10000);
    for i in 0..10100 {
        let r = Request {
            reading: corpus[i % corpus.len()].into(),
            context: String::new(),
            kind: InputKind::Normal,
            private: false,
        };
        let t = Instant::now();
        let _ = engine.submit(r)?;
        if i >= 100 {
            timings.push(t.elapsed().as_nanos());
        }
    }
    let p50 = percentile(&mut timings, 50);
    let p95 = percentile(&mut timings, 95);
    let p99 = percentile(&mut timings, 99);
    let max = *timings.last().unwrap();
    let rss = std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("VmRSS:"))
                .map(str::to_owned)
        });
    let result = json!({"version":"0.1.0","build":"use cargo run --release -- bench for release results","engine":"handcrafted_sample_dictionary_not_mozc","model":"disabled","samples":timings.len(),"warmups":100,"measurement":"in-process Engine::submit, excludes HTTP, OS input, renderer, real model, and production dictionary","p50_us":p50 as f64/1000.0,"p95_us":p95 as f64/1000.0,"p99_us":p99 as f64/1000.0,"max_us":max as f64/1000.0,"process_rss":rss,"logical_cpus":std::thread::available_parallelism().map(|n|n.get()).ok(),"goals":{"base_p95_ms":10,"ai_p95_ms":30,"total_memory_mb":200,"status":"NOT validated by this toy-corpus benchmark"}});
    println!(
        "{}",
        serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?
    );
    Ok(())
}
fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("help") | Some("--help") => {
            help();
            Ok(())
        }
        Some("bench") => bench(),
        Some("pipeline") => {
            validate_options(
                &args,
                1,
                &[
                    "--mozc-worker",
                    "--mozc-data",
                    "--profile-root",
                    "--resident-worker",
                    "--model",
                    "--budget-ms",
                    "--mozc-budget-ms",
                ],
                &["--zenz-tokenizer-compat"],
            )?;
            let resident_worker = val(&args, "--resident-worker").map(PathBuf::from);
            let model = val(&args, "--model").map(PathBuf::from);
            let tokenizer_compat = args.iter().any(|s| s == "--zenz-tokenizer-compat");
            if resident_worker.is_some() != model.is_some() || (tokenizer_compat && model.is_none())
            {
                return Err("resident worker and model must be configured together".into());
            }
            let config = kaeru_ime::pipeline::Config {
                mozc_worker: val(&args, "--mozc-worker")
                    .ok_or("--mozc-worker is required")?
                    .into(),
                mozc_data: val(&args, "--mozc-data")
                    .ok_or("--mozc-data is required")?
                    .into(),
                profile_root: val(&args, "--profile-root")
                    .unwrap_or(".experiments/pipeline-profiles")
                    .into(),
                resident_worker,
                model,
                tokenizer_compat,
                model_budget: budget(&args, "--budget-ms")?,
                mozc_budget: budget(&args, "--mozc-budget-ms")?,
            };
            if tokenizer_compat {
                eprintln!("EXPERIMENT: overriding GGUF pre-tokenizer to gpt-2. Tokenizer equivalence is not fully certified.");
            }
            kaeru_ime::pipeline::run(config)
        }
        Some(cmd @ ("ibus" | "ibus-stdio" | "tsf-server")) => {
            validate_engine_options(
                &args,
                1,
                &[
                    "--mozc-worker",
                    "--mozc-data",
                    "--profile-root",
                    "--mozc-budget-ms",
                ],
                &["--user-config"],
            )?;
            let native = match (val(&args, "--mozc-worker"), val(&args, "--mozc-data")) {
                (Some(worker), Some(data)) => Some(kaeru_ime::resident::MozcWorker::new(
                    Path::new(worker),
                    Path::new(data),
                    Path::new(val(&args, "--profile-root").unwrap_or(".experiments/ibus-profiles")),
                )?),
                (None, None)
                    if val(&args, "--profile-root").is_none()
                        && val(&args, "--mozc-budget-ms").is_none() =>
                {
                    None
                }
                _ => return Err("--mozc-worker and --mozc-data must be configured together".into()),
            };
            let mut session = kaeru_ime::interaction::Session::new(
                make_engine(&args)?,
                native,
                budget(&args, "--mozc-budget-ms")?,
            );
            if let Some(v2) = make_v2_engine(&args)? {
                session = session.with_v2_engine(v2);
            }
            session.set_legacy_rules(!args.iter().any(|a| a == "--no-legacy-rules"));
            if cmd == "ibus-stdio" {
                if args.iter().any(|a| a == "--user-config") {
                    kaeru_ime::ibus::run_stdio_with_user_config(session)
                } else {
                    kaeru_ime::ibus::run_stdio(session)
                }
            } else if cmd == "tsf-server" {
                kaeru_ime::tsf_server::run_tsf_pipe_server(session)
            } else {
                kaeru_ime::ibus::run_ibus_daemon_component(session)
            }
        }
        Some("ibus-xml") => {
            validate_options(&args, 1, &["--exec"], &[])?;
            let exec_cmd = val(&args, "--exec").unwrap_or("kaeru-ime ibus");
            print!("{}", kaeru_ime::ibus::component_xml(exec_cmd));
            Ok(())
        }
        Some("convert") => {
            validate_engine_options(&args, 1, &[], &[])?;
            let request: Request = serde_json::from_slice(&read_stdin(16 * 1024)?)
                .map_err(|_| "stdin must contain one valid Request JSON object")?;
            kaeru_ime::validate_request(&request).map_err(str::to_owned)?;
            let mut engine = make_engine(&args)?;
            let base = engine.submit(request)?;
            emit_json(&base)?;
            if base.detail == "reranking_pending" {
                for _ in 0..10001 {
                    std::thread::sleep(Duration::from_millis(1));
                    let s = engine.poll(base.revision).unwrap();
                    if s.detail != "reranking_pending" {
                        emit_json(&s)?;
                        break;
                    }
                }
            }
            Ok(())
        }
        Some("mozc-import") => {
            use kaeru_ime::native::NativeConversion;
            let path = args
                .get(1)
                .filter(|s| !s.starts_with("--"))
                .ok_or("native JSON snapshot path required")?;
            validate_engine_options(
                &args,
                2,
                &["--segment"],
                &["--context-stdin", "--sensitive", "--private"],
            )?;
            let context = if args.iter().any(|s| s == "--context-stdin") {
                String::from_utf8(read_stdin(1024)?)
                    .map_err(|_| "context stdin must be valid UTF-8")?
            } else {
                String::new()
            };
            if context.chars().count() > 256 {
                return Err("context exceeds 256 characters".into());
            }
            let conversion = NativeConversion::from_path(Path::new(path))?;
            let segment = val(&args, "--segment")
                .unwrap_or("0")
                .parse::<usize>()
                .map_err(|_| "invalid segment index")?;
            let kind = if args.iter().any(|s| s == "--sensitive") {
                InputKind::Sensitive
            } else {
                InputKind::Normal
            };
            let request = conversion.request(
                segment,
                context,
                kind.clone(),
                args.iter().any(|s| s == "--private"),
            )?;
            kaeru_ime::validate_request(&request).map_err(str::to_owned)?;
            let candidates = if kind == InputKind::Normal {
                conversion.model_candidates(segment)?
            } else {
                Vec::new()
            };
            let mut engine = make_engine(&args)?;
            let base = engine.submit_external(request, candidates)?;
            emit_json(&conversion.project(segment, &base)?)?;
            if base.detail == "reranking_pending" {
                for _ in 0..10001 {
                    std::thread::sleep(Duration::from_millis(1));
                    let update = engine.poll(base.revision).ok_or("lost revision")?;
                    if update.detail != "reranking_pending" {
                        emit_json(&conversion.project(segment, &update)?)?;
                        break;
                    }
                }
            }
            Ok(())
        }
        Some("jsonl") => {
            validate_engine_options(&args, 1, &[], &[])?;
            use std::io::BufRead;
            let mut engine = make_engine(&args)?;
            // Explicit request-response baseline protocol for an eventual Mozc bridge.
            // It is not a working Mozc client; asynchronous updates are UI-only today.
            let stdin = std::io::stdin();
            let mut input = stdin.lock();
            loop {
                let mut bytes = Vec::new();
                let count = (&mut input)
                    .take(16385)
                    .read_until(b'\n', &mut bytes)
                    .map_err(|e| e.to_string())?;
                if count == 0 {
                    break;
                }
                if count > 16384 {
                    return Err("JSONL line exceeds 16 KiB".into());
                }
                let response = serde_json::from_slice::<Request>(&bytes)
                    .map_err(|_| "invalid request".to_string())
                    .and_then(|r| engine.submit(r));
                emit_json(&match response {
                    Ok(s) => json!(s),
                    Err(e) => json!({"error":e}),
                })?;
            }
            Ok(())
        }
        Some("onnx-score") => {
            validate_options(
                &args,
                1,
                &[
                    "--onnx-model",
                    "--onnx-tokenizer",
                    "--onnx-dylib",
                    "--max-tokens",
                ],
                &["--user-config"],
            )?;
            let model_path =
                Path::new(val(&args, "--onnx-model").ok_or("--onnx-model is required")?);
            let tok_path =
                Path::new(val(&args, "--onnx-tokenizer").ok_or("--onnx-tokenizer is required")?);
            let dylib_path = val(&args, "--onnx-dylib").map(Path::new);
            let max_tokens = val(&args, "--max-tokens")
                .unwrap_or("192")
                .parse::<usize>()
                .map_err(|_| "invalid --max-tokens")?;
            let mut reranker = OnnxCrossEncoderReranker::new(model_path, tok_path, dylib_path)?;
            reranker.max_tokens = max_tokens;
            use std::io::BufRead;
            let stdin = std::io::stdin();
            let mut input = stdin.lock();
            loop {
                let mut bytes = Vec::new();
                let count = (&mut input)
                    .take(128 * 1024 + 1)
                    .read_until(b'\n', &mut bytes)
                    .map_err(|e| e.to_string())?;
                if count == 0 {
                    break;
                }
                if count > 128 * 1024 {
                    return Err("JSONL line exceeds 128 KiB".into());
                }
                let item: serde_json::Value =
                    serde_json::from_slice(&bytes).map_err(|e| format!("invalid JSON: {e}"))?;
                let kind = item.get("type").and_then(|v| v.as_str()).unwrap_or("score");
                match kind {
                    "format" | "policy" => {
                        let request: Request = serde_json::from_value(item["request"].clone())
                            .map_err(|_| "invalid request")?;
                        kaeru_ime::validate_request(&request).map_err(str::to_owned)?;
                        let candidates: Vec<kaeru_ime::Candidate> =
                            serde_json::from_value(item["candidates"].clone())
                                .map_err(|_| "invalid candidates")?;
                        let metadata: Vec<kaeru_ime::CandidateMetadata> =
                            serde_json::from_value(item["metadata"].clone())
                                .map_err(|_| "invalid metadata")?;
                        if kind == "format" {
                            let base = metadata
                                .iter()
                                .position(|m| m.edit_kind == kaeru_ime::EditKind::Exact)
                                .unwrap_or(0);
                            let baseline = candidates.get(base).ok_or("missing baseline")?;
                            let pairs: Vec<_> = candidates
                                .iter()
                                .enumerate()
                                .map(|(i, c)| {
                                    let formatter = if item["input_format"] == "plan_v2" {
                                        kaeru_ime::onnx_reranker::format_plan_reranker_pair
                                    } else {
                                        kaeru_ime::onnx_reranker::format_diff_reranker_pair
                                    };
                                    formatter(&request, c, metadata.get(i), &baseline.text)
                                })
                                .collect();
                            emit_json(&json!({"pairs":pairs}))?;
                        } else {
                            let scores: Vec<f32> = serde_json::from_value(item["scores"].clone())
                                .map_err(|_| "invalid scores")?;
                            let config = serde_json::from_value(item["config"].clone())
                                .map_err(|_| "invalid decision config")?;
                            let (order, tier, combined) = kaeru_ime::model::apply_decision_policy(
                                &request,
                                &candidates,
                                &metadata,
                                &scores,
                                &config,
                            );
                            emit_json(&json!({"order":order,"tier":tier,"combined":combined}))?;
                        }
                    }
                    "encode" => {
                        let q = item.get("query").and_then(|v| v.as_str()).unwrap_or("");
                        let p = item.get("passage").and_then(|v| v.as_str()).unwrap_or("");
                        let t0 = Instant::now();
                        let ids = reranker.tokenizer().encode_pair(q, p, reranker.max_tokens);
                        let elapsed_us = t0.elapsed().as_nanos() as f64 / 1000.0;
                        emit_json(&json!({"ids": ids, "elapsed_us": elapsed_us}))?;
                    }
                    "score" => {
                        let pairs_val = item
                            .get("pairs")
                            .and_then(|v| v.as_array())
                            .ok_or("missing pairs array")?;
                        let mut pairs = Vec::with_capacity(pairs_val.len());
                        for pv in pairs_val {
                            let arr = pv.as_array().ok_or("each pair must be [query, passage]")?;
                            let q = arr.first().and_then(|v| v.as_str()).unwrap_or("");
                            let p = arr.get(1).and_then(|v| v.as_str()).unwrap_or("");
                            pairs.push((q.to_string(), p.to_string()));
                        }
                        let t0 = Instant::now();
                        let scores = reranker.score_pairs(&pairs)?;
                        let elapsed_us = t0.elapsed().as_nanos() as f64 / 1000.0;
                        emit_json(&json!({"scores": scores, "elapsed_us": elapsed_us}))?;
                    }
                    _ => return Err("unknown onnx-score command type".into()),
                }
            }
            Ok(())
        }
        Some("mozc-candidates") | Some("mozc-lattice") => {
            validate_options(
                &args,
                1,
                &[
                    "--mozc-worker",
                    "--mozc-data",
                    "--profile-root",
                    "--mozc-budget-ms",
                    "--candidate-limit",
                ],
                &["--user-config"],
            )?;
            let worker_path =
                Path::new(val(&args, "--mozc-worker").ok_or("--mozc-worker is required")?);
            let data_path = Path::new(val(&args, "--mozc-data").ok_or("--mozc-data is required")?);
            let profile_root =
                Path::new(val(&args, "--profile-root").unwrap_or(".experiments/pipeline-profiles"));
            let mozc_budget = budget(&args, "--mozc-budget-ms")?;
            let mut mozc =
                kaeru_ime::resident::MozcWorker::new(worker_path, data_path, profile_root)?;
            let mut req_id = 0u64;
            use std::io::BufRead;
            let stdin = std::io::stdin();
            let mut input = stdin.lock();
            loop {
                let mut bytes = Vec::new();
                let count = (&mut input)
                    .take(32 * 1024 + 1)
                    .read_until(b'\n', &mut bytes)
                    .map_err(|e| e.to_string())?;
                if count == 0 {
                    break;
                }
                if count > 32 * 1024 {
                    return Err("JSONL line exceeds 32 KiB".into());
                }
                let req: Request = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
                req_id += 1;
                let t0 = Instant::now();
                if args[0] == "mozc-lattice" {
                    let limit = val(&args, "--candidate-limit")
                        .unwrap_or("128")
                        .parse::<u32>()
                        .map_err(|_| "invalid candidate limit")?;
                    match mozc.lattice_paths(req_id, &req, limit, mozc_budget) {
                        Ok(lattice) => emit_json(&json!({"ok":true,"lattice":lattice,
                            "elapsed_us":t0.elapsed().as_micros()}))?,
                        Err(error) => emit_json(&json!({"ok":false,"error":error}))?,
                    }
                    continue;
                }
                match mozc.convert(req_id, &req, 64, mozc_budget) {
                    Ok(conv) => {
                        let pool = kaeru_ime::interaction::native_candidate_pool(&conv)?;
                        let elapsed_us = t0.elapsed().as_nanos() as f64 / 1000.0;
                        emit_json(
                            &json!({"ok": true, "conversion": conv, "candidate_pool": pool, "elapsed_us": elapsed_us}),
                        )?;
                    }
                    Err(e) => {
                        emit_json(&json!({"ok": false, "error": e}))?;
                    }
                }
            }
            Ok(())
        }
        Some("session-eval") => {
            validate_engine_options(
                &args,
                1,
                &[
                    "--mozc-worker",
                    "--mozc-data",
                    "--profile-root",
                    "--mozc-budget-ms",
                ],
                &["--user-config"],
            )?;
            let native = match (val(&args, "--mozc-worker"), val(&args, "--mozc-data")) {
                (Some(worker), Some(data)) => Some(kaeru_ime::resident::MozcWorker::new(
                    Path::new(worker),
                    Path::new(data),
                    Path::new(
                        val(&args, "--profile-root").unwrap_or(".experiments/pipeline-profiles"),
                    ),
                )?),
                (None, None) => None,
                _ => return Err("--mozc-worker and --mozc-data must be configured together".into()),
            };
            let mut session = kaeru_ime::interaction::Session::new(
                make_engine(&args)?,
                native,
                budget(&args, "--mozc-budget-ms")?,
            );
            if let Some(v2) = make_v2_engine(&args)? {
                session = session.with_v2_engine(v2);
            }
            session.set_legacy_rules(!args.iter().any(|a| a == "--no-legacy-rules"));
            use std::io::BufRead;
            let stdin = std::io::stdin();
            let mut input = stdin.lock();
            loop {
                let mut bytes = Vec::new();
                let count = (&mut input)
                    .take(32 * 1024 + 1)
                    .read_until(b'\n', &mut bytes)
                    .map_err(|e| e.to_string())?;
                if count == 0 {
                    break;
                }
                let req: Request = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
                let t0 = Instant::now();
                let mut proj = session.submit(req)?;
                let initial_wall_ms = t0.elapsed().as_secs_f64() * 1000.0;
                let rev = proj["revision"].as_u64().unwrap_or(0);
                if proj["detail"].as_str() == Some("reranking_pending") {
                    for _ in 0..2000 {
                        std::thread::sleep(Duration::from_micros(250));
                        if let Ok(polled) = session.poll(rev) {
                            proj = polled;
                            if proj["detail"].as_str() != Some("reranking_pending") {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                }
                let total_ms = t0.elapsed().as_nanos() as f64 / 1_000_000.0;
                emit_json(&json!({
                    "candidates": proj["candidates"],
                    "segments": proj["segments"],
                    "detail": proj["detail"],
                    "base_us": proj["base_us"],
                    "total_us": proj["total_us"],
                    "wall_ms": total_ms,
                    "initial_wall_ms": initial_wall_ms,
                }))?;
            }
            Ok(())
        }
        Some(_) => Err("unknown command; run --help".into()),
    }
}
fn main() {
    if let Err(error) = run() {
        eprintln!("Error: {error}");
        std::process::exit(1);
    }
}
