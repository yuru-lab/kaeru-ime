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
        "kaeru-ime {version} • Local-first Japanese/Bilingual AI IME (Pure Rust v2 core)\n\n\
  kaeru-ime ibus       [--model-dir DIR] --lexicon-dir DIR\n\
  kaeru-ime tsf-server [--model-dir DIR] --lexicon-dir DIR\n\
  kaeru-ime ibus-stdio [--model-dir DIR --lexicon-dir DIR | --demo-rules] [--user-config]\n\
  kaeru-ime ibus-xml   [--exec COMMAND]\n\
  kaeru-ime convert    [--demo-rules] < request.json\n\
  kaeru-ime jsonl      [--dictionary file.tsv] < requests.jsonl\n\
  kaeru-ime bench\n\n\
All inference runs 100% locally. No network telemetry."
    );
}

const ENGINE_VALUES: &[&str] = &[
    "--dictionary",
    "--model-dir",
    "--lexicon-dir",
    "--mode",
    "--budget-ms",
];

const ENGINE_FLAGS: &[&str] = &["--demo-rules"];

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
fn asset_failure(step: Step, path: &Path, _detail: &str) -> Cause {
    match step {
        Step::Model => {
            // `--model-dir` points to a directory containing `explorer.k3` (`KRUPH3SL`) and
            // `charlm.kclm` (`KRCLM001`). Probe both files without leaking paths.
            if let Err(e) = path.metadata() {
                return Cause::from_io(&e);
            }
            for (name, expected_magic) in [
                (
                    kaeru_engine::neural::EXPLORER_FILENAME,
                    kaeru_engine::neural::EXPLORER_MAGIC,
                ),
                (
                    kaeru_engine::neural::CHARLM_FILENAME,
                    kaeru_engine::neural::CHARLM_MAGIC,
                ),
            ] {
                let file_path = path.join(name);
                match file_path.metadata() {
                    Err(e) => return Cause::from_io(&e),
                    Ok(m) if m.is_dir() => return Cause::IsADirectory,
                    Ok(m) if !m.is_file() => return Cause::InvalidInput,
                    _ => {}
                }
                let mut file = match std::fs::File::open(&file_path) {
                    Ok(f) => f,
                    Err(e) => return Cause::from_io(&e),
                };
                let mut magic = [0u8; 8];
                match file.read_exact(&mut magic) {
                    Ok(()) if &magic == expected_magic => {}
                    Err(e) if e.kind() != std::io::ErrorKind::UnexpectedEof => {
                        return Cause::from_io(&e);
                    }
                    _ => return Cause::NotAModelFile,
                }
            }
            return Cause::ModelRejected;
        }
        Step::NeuralLexicons => return Cause::LexiconCorrupt,
        _ => {}
    }
    match path.metadata() {
        Err(e) => return Cause::from_io(&e),
        Ok(m) if m.is_dir() => return Cause::IsADirectory,
        Ok(m) if !m.is_file() => return Cause::InvalidInput,
        _ => {}
    }
    if let Err(e) = std::fs::File::open(path) {
        return Cause::from_io(&e);
    }
    match step {
        Step::Dictionary => Cause::InvalidDictionary,
        Step::English => Cause::InvalidEnglish,
        Step::KanjiLexicon | Step::VocabLexicon => Cause::LexiconCorrupt,
        Step::Model | Step::NeuralLexicons | Step::Options | Step::Ibus => {
            unreachable!("handled above or not a startup asset")
        }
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
            if matches!(step, Step::English) && matches!(cause, Cause::FileMissing) {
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

fn make_neural_engine(
    args: &[String],
    initial_disabled: bool,
    initial_cpu_threads: usize,
) -> Result<Option<kaeru_engine::decoder::ResidentEngine>, LaunchError> {
    let model_dir_arg = val(args, "--model-dir").map(Path::new);
    let lex_dir_arg = val(args, "--lexicon-dir").map(Path::new);
    if model_dir_arg.is_none() && lex_dir_arg.is_none() {
        for step in [
            Step::KanjiLexicon,
            Step::VocabLexicon,
            Step::NeuralLexicons,
            Step::Model,
            Step::English,
        ] {
            skipped(step);
        }
        return Ok(None);
    }
    let Some(lex_dir) = lex_dir_arg else {
        return Err(LaunchError(
            Cause::InvalidInput,
            "--lexicon-dir is required when --model-dir is specified".into(),
        ));
    };
    let mode = match val(args, "--mode").unwrap_or("beam") {
        "beam" | "neural-beam" | "neural_beam" => kaeru_engine::DecoderMode::NeuralBeam,
        "fast" | "neural-fast" | "neural_fast" => kaeru_engine::DecoderMode::NeuralFast,
        other => return Err(format!("invalid --mode: {other}").into()),
    };

    let kanji_path = lex_dir.join("kanji_readings.klex");
    let kanji = load_asset(Step::KanjiLexicon, &kanji_path, || {
        kaeru_engine::KanjiReadingsTable::open(&kanji_path)
    })?;
    let vocab_path = lex_dir.join("vocab_trie.klex");
    let vocab = load_asset(Step::VocabLexicon, &vocab_path, || {
        kaeru_engine::VocabTrie::open(&vocab_path)
    })?;
    let english = load_asset(Step::English, &lex_dir.join("english_freq.tsv"), || {
        kaeru_engine::EnglishAssist::load_from_dir(lex_dir)
    })
    .ok();
    let engine_cfg = kaeru_engine::EngineConfig {
        mode,
        cpu_threads: initial_cpu_threads,
        ..kaeru_engine::EngineConfig::default()
    };

    let Some(model_dir) = model_dir_arg else {
        skipped(Step::NeuralLexicons);
        skipped(Step::Model);
        let tankanji = std::sync::Arc::new(kaeru_engine::TankanjiIndex::from_kanji_table(&kanji));
        let lexical = kaeru_engine::LexicalPredictor::new(kanji, vocab, english)
            .with_personal(kaeru_engine::PersonalIndex::new(1000));
        return Ok(Some(kaeru_engine::decoder::ResidentEngine::new_disabled(
            None,
            None,
            tankanji,
            std::sync::Arc::new(lexical),
            engine_cfg,
        )));
    };

    let lexicons = std::sync::Arc::new(load_asset(Step::NeuralLexicons, model_dir, || {
        kaeru_engine::NeuralLexicons::open(lex_dir, Some(model_dir))
    })?);
    let assets = kaeru_engine::NeuralAssets::from_dir(model_dir);
    if initial_disabled {
        skipped(Step::Model);
        let tankanji = std::sync::Arc::new(kaeru_engine::TankanjiIndex::from_kanji_table(&kanji));
        let lexical = kaeru_engine::LexicalPredictor::new(kanji, vocab, english)
            .with_personal(kaeru_engine::PersonalIndex::new(1000));
        return Ok(Some(kaeru_engine::decoder::ResidentEngine::new_disabled(
            Some(assets),
            Some(lexicons),
            tankanji,
            std::sync::Arc::new(lexical),
            engine_cfg,
        )));
    }
    let threads = kaeru_engine::resolve_cpu_threads(initial_cpu_threads);
    let neural = load_asset(Step::Model, model_dir, || {
        kaeru_engine::NeuralEngine::open_with_threads(&assets, threads)
    })?;
    let mut engine = kaeru_engine::ConversionEngine::new(
        neural,
        assets,
        lexicons,
        kanji,
        vocab,
        kaeru_engine::PersonalIndex::new(1000),
        engine_cfg,
    );
    if let Some(eng) = english {
        engine = engine.with_english(eng);
    }
    Ok(Some(kaeru_engine::decoder::ResidentEngine::Loaded(
        Box::new(engine),
    )))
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
    let (initial_disabled, initial_cpu_threads) = config.as_ref().map_or((false, 0), |handle| {
        let cfg = handle.get();
        (
            cfg.active_model == "none" || !cfg.ai_rerank_enabled,
            cfg.cpu_threads,
        )
    });
    validate_engine_options(args, 1, &[], &["--user-config"])?;
    let mut session = kaeru_ime::interaction::Session::new(make_engine(args, mode.is_some())?);
    if let Some(resident) = make_neural_engine(args, initial_disabled, initial_cpu_threads)? {
        session = session.with_v2_resident(resident);
    }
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
            if let Some(resident) = make_neural_engine(&args, false, 0).map_err(|e| e.1)? {
                session = session.with_v2_resident(resident);
            }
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
