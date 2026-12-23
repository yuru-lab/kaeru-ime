use kaeru_ime::config::UserConfigHandle;
use kaeru_ime::diag_log::{self, log, Cause, LogEvent, Mode, Outcome, Step};
use kaeru_ime::dictionary::Dictionary;
use kaeru_ime::engine::Engine;
use kaeru_ime::ibus::IbusBridge;
use kaeru_ime::model::{DemoReranker, Reranker};
use kaeru_ime::{InputKind, Request};
use serde_json::json;
use std::io::{BufRead, Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

fn emit_json<T: serde::Serialize>(value: &T) -> Result<(), String> {
    let mut output = std::io::stdout().lock();
    serde_json::to_writer(&mut output, value).map_err(|e| e.to_string())?;
    writeln!(output)
        .and_then(|_| output.flush())
        .map_err(|e| e.to_string())
}

fn help() {
    let version = kaeru_ime::VERSION;
    println!(
        "kaeru-ime {version} • Local-first Japanese/Bilingual AI IME (Pure Rust FSM core)\n\n\
  kaeru-ime ibus       --model MODEL.gguf --lexicon-dir DIR --llama-dylib LIB\n\
  kaeru-ime tsf-server --model MODEL.gguf --lexicon-dir DIR --llama-dylib LIB\n\
  kaeru-ime ibus-stdio [--model ... | --demo-rules] [--user-config]\n\
  kaeru-ime ibus-xml   [--exec COMMAND]\n\
  kaeru-ime convert    [--demo-rules] < request.json\n\
  kaeru-ime jsonl      [--dictionary file.tsv] < requests.jsonl\n\
  kaeru-ime bench\n\n\
All inference runs 100% locally. No network telemetry."
    );
}

const ENGINE_VALUES: &[&str] = &[
    "--dictionary",
    "--llama-dylib",
    "--model",
    "--lexicon-dir",
    "--rescore-model",
    "--beam-width",
    "--rescore-alpha",
    "--rescore-skip-margin",
    "--self-rescore-alpha",
    "--prompt-format",
    "--threads",
    "--gpu-layers",
    "--budget-ms",
    // Backward-compatible legacy flag aliases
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
];

const ENGINE_FLAGS: &[&str] = &["--demo-rules", "--no-legacy-rules"];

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

fn val_opt<'a>(args: &'a [String], primary: &str, legacy: &str) -> Option<&'a str> {
    val(args, primary).or_else(|| val(args, legacy))
}

// Keep detailed CLI errors separate from the resident cause code.
struct LaunchError(Cause, String);

impl From<String> for LaunchError {
    fn from(detail: String) -> Self {
        log(LogEvent::StartupFailed {
            step: Step::Options,
            elapsed: Duration::ZERO,
            cause: Cause::InvalidOptions,
        });
        Self(Cause::InvalidOptions, detail)
    }
}

impl From<&str> for LaunchError {
    fn from(detail: &str) -> Self {
        detail.to_owned().into()
    }
}

fn skipped(step: Step) {
    log(LogEvent::StartupStep {
        step,
        elapsed: Duration::ZERO,
        outcome: Outcome::Skipped,
    });
}

// The engine returns strings. Probe the failed asset without copying its path or message.
fn asset_failure(step: Step, path: &Path, detail: &str) -> Cause {
    match path.metadata() {
        Err(e) => return Cause::from_io(&e),
        Ok(m) if m.is_dir() => return Cause::IsADirectory,
        Ok(m) if !m.is_file() => return Cause::InvalidInput,
        _ => {}
    }
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(e) => return Cause::from_io(&e),
    };
    match step {
        Step::Dictionary => Cause::InvalidDictionary,
        Step::Graph => Cause::InvalidGraph,
        Step::English => Cause::InvalidEnglish,
        Step::LlamaLibrary if detail.starts_with("incompatible libllama") => {
            Cause::IncompatibleLibrary
        }
        Step::LlamaLibrary => Cause::LibraryRefused,
        Step::Model | Step::Rescorer => match detail {
            "llama_init_from_model failed" => Cause::ModelContextFailed,
            "llama_batch_ext_init failed" => Cause::ModelBatchFailed,
            _ => {
                let mut magic = [0; 4];
                match file.read_exact(&mut magic) {
                    Ok(()) if &magic == b"GGUF" => Cause::ModelRejected,
                    Err(e) if e.kind() != std::io::ErrorKind::UnexpectedEof => Cause::from_io(&e),
                    _ => Cause::NotAModelFile,
                }
            }
        },
        Step::KanjiLexicon | Step::VocabLexicon => Cause::LexiconCorrupt,
        Step::Options | Step::Ibus => unreachable!("not a startup asset"),
    }
}

fn load_asset<T>(
    step: Step,
    path: &Path,
    load: impl FnOnce() -> Result<T, String>,
) -> Result<T, LaunchError> {
    let start = Instant::now();
    let result = load();
    let elapsed = start.elapsed();
    match result {
        Ok(value) => {
            log(LogEvent::StartupStep {
                step,
                elapsed,
                outcome: Outcome::Ok,
            });
            Ok(value)
        }
        Err(detail) => {
            let cause = asset_failure(step, path, &detail);
            if matches!(step, Step::Graph | Step::English) && matches!(cause, Cause::FileMissing) {
                skipped(step);
            } else {
                log(LogEvent::StartupFailed {
                    step,
                    elapsed,
                    cause,
                });
            }
            Err(LaunchError(cause, detail))
        }
    }
}

// llama.cpp synchronizes CPU workers on every decode step. An oversubscribed
// pool can consume the whole conversion budget waiting at those barriers.
fn inference_threads(requested: i32, available: Option<usize>) -> i32 {
    let limit = match available {
        Some(3) => 2, // leave one CPU for input on small three-core machines
        Some(n) => i32::try_from(n).unwrap_or(i32::MAX),
        None => requested,
    };
    requested.min(limit).max(1)
}

fn make_neural_engine(
    args: &[String],
) -> Result<Option<kaeru_engine::ConversionEngine<kaeru_engine::VocabTrie>>, LaunchError> {
    let Some(model_path) = val_opt(args, "--model", "--v2-model") else {
        for step in [
            Step::KanjiLexicon,
            Step::VocabLexicon,
            Step::LlamaLibrary,
            Step::Model,
            Step::Graph,
            Step::English,
            Step::Rescorer,
        ] {
            skipped(step);
        }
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
    let dylib =
        Path::new(val_opt(args, "--llama-dylib", "--v2-llama-dylib").unwrap_or(default_dylib));
    let lex_dir = Path::new(
        val_opt(args, "--lexicon-dir", "--v2-lexicon-dir")
            .unwrap_or(".experiments/v2-assets/lexicon"),
    );
    let beam_width = val_opt(args, "--beam-width", "--v2-beam-width")
        .unwrap_or("1")
        .parse::<usize>()
        .map_err(|_| "invalid --beam-width")?;
    let threads = val_opt(args, "--threads", "--v2-threads")
        .unwrap_or("4")
        .parse::<i32>()
        .map_err(|_| "invalid --threads")?;
    let available = std::thread::available_parallelism().ok().map(|n| n.get());
    let threads = inference_threads(threads, available);
    let gpu_layers = val_opt(args, "--gpu-layers", "--v2-gpu-layers")
        .unwrap_or("0")
        .parse::<i32>()
        .map_err(|_| "invalid --gpu-layers")?;
    let rescore_alpha = val_opt(args, "--rescore-alpha", "--v2-rescore-alpha")
        .unwrap_or("0.25")
        .parse::<f32>()
        .map_err(|_| "invalid --rescore-alpha")?;
    let prompt_format =
        match val_opt(args, "--prompt-format", "--v2-prompt-format").unwrap_or("zenz") {
            "zenz" => kaeru_engine::PromptFormat::ZenzV3,
            "kaeru-core" | "kaeru_core_v1" => kaeru_engine::PromptFormat::KaeruCoreV1,
            "kaeru-core-v2" | "kaeru_core_v2" => kaeru_engine::PromptFormat::KaeruCoreV2,
            "kaeru-core-v3" | "kaeru_core_v3" => kaeru_engine::PromptFormat::KaeruCoreV3,
            other => return Err(format!("invalid --prompt-format: {other}").into()),
        };
    let default_skip_margin = if prompt_format == kaeru_engine::PromptFormat::KaeruCoreV3 {
        "5.0"
    } else {
        "3.5"
    };
    let rescore_skip_margin = val_opt(args, "--rescore-skip-margin", "--v2-rescore-skip-margin")
        .unwrap_or(default_skip_margin)
        .parse::<f32>()
        .map_err(|_| "invalid --rescore-skip-margin")?;
    let explicit_self_alpha = val_opt(args, "--self-rescore-alpha", "--v2-self-rescore-alpha")
        .map(|s| s.parse::<f32>().map_err(|_| "invalid --self-rescore-alpha"))
        .transpose()?;
    let gpt2_compat = prompt_format == kaeru_engine::PromptFormat::ZenzV3;

    let kanji_path = lex_dir.join("kanji_readings.klex");
    let kanji = load_asset(Step::KanjiLexicon, &kanji_path, || {
        kaeru_engine::KanjiReadingsTable::open(&kanji_path)
    })?;
    let vocab_path = lex_dir.join("vocab_trie.klex");
    let vocab = load_asset(Step::VocabLexicon, &vocab_path, || {
        kaeru_engine::VocabTrie::open(&vocab_path)
    })?;
    let api = load_asset(Step::LlamaLibrary, dylib, || {
        kaeru_engine::llama_ffi::LlamaApi::load(dylib)
    })?;
    let model_path = Path::new(model_path);
    let llama = load_asset(Step::Model, model_path, || {
        kaeru_engine::LlamaRuntime::from_api(
            api,
            model_path,
            kaeru_engine::LlamaConfig {
                n_ctx: 512,
                n_batch: 192,
                n_seq_max: (beam_width * 2 + 2).max(10) as u32,
                n_threads: threads,
                n_gpu_layers: gpu_layers,
                gpt2_pretokenizer_compat: gpt2_compat,
            },
        )
    })?;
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
        if let Ok(g) = load_asset(Step::Graph, &gpath, || {
            if !gpath.is_file() {
                return Err("graph path is not a regular file".into());
            }
            kaeru_engine::KnowledgeGraph::open(&gpath)
        }) {
            engine = engine.with_graph(g);
        }
    } else {
        skipped(Step::Graph);
    }
    if let Ok(eng) = load_asset(Step::English, &lex_dir.join("english_freq.tsv"), || {
        kaeru_engine::EnglishAssist::load_from_dir(lex_dir)
    }) {
        engine = engine.with_english(eng);
    }
    if let Some(rm) = val_opt(args, "--rescore-model", "--v2-rescore-model") {
        let rm_cfg = kaeru_engine::LlamaConfig {
            n_ctx: 256,
            n_batch: 128,
            n_seq_max: 5,
            n_threads: threads,
            n_gpu_layers: gpu_layers,
            gpt2_pretokenizer_compat: false,
        };
        let rescorer = load_asset(Step::Rescorer, Path::new(rm), || {
            kaeru_engine::LlamaRuntime::load(dylib, Path::new(rm), rm_cfg)
        })?;
        engine = engine.with_rescorer(rescorer);
    } else {
        skipped(Step::Rescorer);
    }
    Ok(Some(engine))
}

fn make_engine(args: &[String], resident: bool) -> Result<Engine, LaunchError> {
    let mut dict = Dictionary::demo();
    if let Some(path) = val(args, "--dictionary").map(Path::new) {
        let rows = load_asset(Step::Dictionary, path, || dict.import_mozc(path))?;
        if !resident {
            eprintln!("Imported {rows} user dictionary rows");
        }
    } else {
        skipped(Step::Dictionary);
    }
    let budget = budget(args, "--budget-ms")?;
    let model: Option<Box<dyn Reranker>> = if args.iter().any(|a| a == "--demo-rules") {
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
    let result = json!({
        "version": kaeru_ime::VERSION,
        "engine": "demo_dictionary",
        "samples": timings.len(),
        "warmups": 100,
        "p50_us": p50 as f64 / 1000.0,
        "p95_us": p95 as f64 / 1000.0,
        "p99_us": p99 as f64 / 1000.0,
        "max_us": max as f64 / 1000.0,
        "process_rss": rss,
        "logical_cpus": std::thread::available_parallelism().map(|n| n.get()).ok(),
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&result).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn run_ime(args: &[String], mode: Option<Mode>) -> Result<Option<(std::path::PathBuf, bool)>, LaunchError> {
    let config = mode.map(UserConfigHandle::for_resident);
    validate_engine_options(args, 1, &[], &["--user-config"])?;
    let mut session = kaeru_ime::interaction::Session::new(make_engine(args, mode.is_some())?);
    if let Some(engine) = make_neural_engine(args)? {
        session = session.with_v2_engine(engine);
    }
    session.set_legacy_rules(!args.iter().any(|a| a == "--no-legacy-rules"));
    let bridge = match config {
        Some(config) => IbusBridge::new_with_user_config(session, config),
        None => IbusBridge::new(session),
    };
    match mode {
        Some(Mode::Ibus) => kaeru_ime::ibus::run_ibus_daemon_component(bridge),
        Some(Mode::TsfServer) => kaeru_ime::tsf_server::run_tsf_pipe_server(bridge).map(|_| None),
        Some(Mode::Stdio) | None => {
            return kaeru_ime::ibus::run_stdio(bridge)
                .map(|_| None)
                .map_err(|(cause, detail)| LaunchError(cause, detail))
        }
    }
    .map_err(|cause| LaunchError(cause, String::new()))
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.into_string().map_err(|_| "invalid_options"))
        .collect::<Result<_, _>>()?;
    if args == ["--kaeru-version"] {
        println!("{}", kaeru_ime::VERSION);
        return Ok(());
    }
    #[cfg(target_os = "linux")]
    let lease = kaeru_ime::admission::enter()?;
    match args.first().map(String::as_str) {
        None | Some("help") | Some("--help") => {
            help();
            Ok(())
        }
        Some("bench") => bench(),
        Some(cmd @ ("ibus" | "ibus-stdio" | "tsf-server")) => {
            let mode = match cmd {
                "ibus" => Some(Mode::Ibus),
                "tsf-server" => Some(Mode::TsfServer),
                _ if args.iter().any(|a| a == "--user-config") => Some(Mode::Stdio),
                _ => None,
            };
            if mode.is_none() {
                return run_ime(&args, None).map(|_| ()).map_err(|e| e.1);
            }
            #[cfg(windows)]
            if cmd == "tsf-server" && kaeru_ime::tsf_server::pending() {
                return Err("更新中です。完了後に Kaeru を起動してください。".into());
            }
            diag_log::install_panic_hook();
            let result = run_ime(&args, mode);
            log(LogEvent::ProcessExit {
                code: i32::from(result.is_err()),
            });
            #[cfg(target_os = "linux")]
            if let Ok(Some((root, selected))) = &result {
                use std::os::unix::process::CommandExt;
                drop(lease);
                let error = std::process::Command::new(root.join("kaeru-ibus.sh"))
                    .env("KAERU_RESTORE_IBUS", if *selected { "1" } else { "0" })
                    .arg("--ibus")
                    .exec();
                return Err(format!("Kaeru の再起動に失敗しました（{error}）。入力メソッドで Kaeru を選択し直してください。"));
            }
            if let Err(error) = result {
                eprintln!("{}", error.0.code());
                std::process::exit(1);
            }
            Ok(())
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
            let mut engine = make_engine(&args, false).map_err(|e| e.1)?;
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
        Some("jsonl") => {
            validate_engine_options(&args, 1, &[], &[])?;
            let mut engine = make_engine(&args, false).map_err(|e| e.1)?;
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
                    Err(e) => json!({"error": e}),
                })?;
            }
            Ok(())
        }
        Some("session-eval") => {
            validate_engine_options(&args, 1, &[], &["--user-config"])?;
            let mut session =
                kaeru_ime::interaction::Session::new(make_engine(&args, false).map_err(|e| e.1)?);
            if let Some(engine) = make_neural_engine(&args).map_err(|e| e.1)? {
                session = session.with_v2_engine(engine);
            }
            session.set_legacy_rules(!args.iter().any(|a| a == "--no-legacy-rules"));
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
    // Bound the first OpenMP barrier before we have a CPU scheduling sample.
    // Set this before starting threads or loading the inference backend.
    #[cfg(target_os = "linux")]
    if std::env::var_os("GOMP_SPINCOUNT").is_none() && std::env::var_os("OMP_WAIT_POLICY").is_none()
    {
        std::env::set_var("GOMP_SPINCOUNT", "1024");
    }
    if let Err(error) = run() {
        eprintln!("Error: {error}");
        std::process::exit(1);
    }
}

#[test]
fn inference_thread_limit_respects_small_hosts_and_user_settings() {
    for (cpus, workers) in [(1, 1), (2, 2), (3, 2), (4, 4), (8, 4)] {
        assert_eq!(inference_threads(4, Some(cpus)), workers);
    }
    assert_eq!(inference_threads(1, Some(3)), 1);
    assert_eq!(inference_threads(4, None), 4);
    assert_eq!(inference_threads(0, Some(8)), 1);
}
