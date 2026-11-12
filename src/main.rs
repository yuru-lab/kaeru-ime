use kaeru_ime::dictionary::Dictionary;
use kaeru_ime::engine::Engine;
use kaeru_ime::model::{DemoReranker, LlamaCppReranker, Reranker};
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
    println!("kaeru-ime 0.1.0 • Rust local pipeline prototype (NOT an installed IME)\n\n  kaeru-ime serve [--port 8876] [--mozc-worker PATH --mozc-data PATH] [model options]\n  kaeru-ime ibus [--mozc-worker PATH --mozc-data PATH] [model options]\n  kaeru-ime ibus-stdio [--mozc-worker PATH --mozc-data PATH] [model options]\n  kaeru-ime ibus-xml [--exec COMMAND]\n  kaeru-ime convert [--demo-rules] < request.json\n  kaeru-ime jsonl [--dictionary file.tsv] < requests.jsonl\n  kaeru-ime bench\n  kaeru-ime pipeline --mozc-worker PATH --mozc-data PATH [--resident-worker PATH --model PATH]\n  kaeru-ime mozc-import snapshot.json [--segment 0] [--context-stdin]\n\nconvert accepts one Request JSON object on stdin (maximum 16 KiB).\nmozc-import --context-stdin accepts UTF-8 context on stdin (maximum 1024 bytes / 256 characters).\nTyped reading/context arguments are rejected; send them through stdin.\n\nOptional, unvalidated local CPU model adapters:\n  --resident-worker /absolute/path/resident-zenz --model /absolute/path/model.gguf\n  --llama-cli /absolute/path/to/llama-cli --model /absolute/path/model.gguf\n  --zenz (use native zenz v3.2 prompt with llama-completion)\n  --zenz-tokenizer-compat (EXPERIMENTAL explicit gpt-2 metadata override)\n  --budget-ms 30 (default; cold-start CLI model will usually time out)\n\nHistory is off by default, session-memory only. No network inference. No OS settings changed.");
}

const ENGINE_VALUES: &[&str] = &[
    "--dictionary",
    "--llama-cli",
    "--resident-worker",
    "--model",
    "--budget-ms",
];
const ENGINE_FLAGS: &[&str] = &["--demo-rules", "--zenz", "--zenz-tokenizer-compat"];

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
    let demo = args.iter().any(|a| a == "--demo-rules");
    let zenz = args.iter().any(|a| a == "--zenz");
    let compat = args.iter().any(|a| a == "--zenz-tokenizer-compat");
    if u8::from(resident.is_some()) + u8::from(cli.is_some()) + u8::from(demo) > 1 {
        return Err("choose one model adapter: resident worker, llama CLI, or demo rules".into());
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
    let model: Option<Box<dyn Reranker>> = if let Some(worker) = resident {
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
        Some("serve") => {
            validate_engine_options(
                &args,
                1,
                &[
                    "--port",
                    "--mozc-worker",
                    "--mozc-data",
                    "--profile-root",
                    "--mozc-budget-ms",
                ],
                &[],
            )?;
            let port = val(&args, "--port")
                .unwrap_or("8876")
                .parse::<u16>()
                .map_err(|_| "invalid port")?;
            let native = match (val(&args, "--mozc-worker"), val(&args, "--mozc-data")) {
                (Some(worker), Some(data)) => Some(kaeru_ime::resident::MozcWorker::new(
                    Path::new(worker),
                    Path::new(data),
                    Path::new(val(&args, "--profile-root").unwrap_or(".experiments/web-profiles")),
                )?),
                (None, None)
                    if val(&args, "--profile-root").is_none()
                        && val(&args, "--mozc-budget-ms").is_none() =>
                {
                    None
                }
                _ => return Err("--mozc-worker and --mozc-data must be configured together".into()),
            };
            let session = kaeru_ime::interaction::Session::new(
                make_engine(&args)?,
                native,
                budget(&args, "--mozc-budget-ms")?,
            );
            kaeru_ime::server::serve(session, port)
        }
        Some(cmd @ ("ibus" | "ibus-stdio")) => {
            validate_engine_options(
                &args,
                1,
                &[
                    "--mozc-worker",
                    "--mozc-data",
                    "--profile-root",
                    "--mozc-budget-ms",
                ],
                &[],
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
            let session = kaeru_ime::interaction::Session::new(
                make_engine(&args)?,
                native,
                budget(&args, "--mozc-budget-ms")?,
            );
            if cmd == "ibus-stdio" {
                kaeru_ime::ibus::run_stdio(session)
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
        Some(_) => Err("unknown command; run --help".into()),
    }
}
fn main() {
    if let Err(error) = run() {
        eprintln!("Error: {error}");
        std::process::exit(1);
    }
}
