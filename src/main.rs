use kaeru_ime::dictionary::Dictionary;
use kaeru_ime::engine::Engine;
use kaeru_ime::model::{DemoReranker, LlamaCppReranker, Reranker};
use kaeru_ime::{InputKind, Request};
use serde_json::json;
use std::io::Write;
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
    println!("kaeru-ime 0.1.0 • Rust local pipeline prototype (NOT an installed IME)\n\n  kaeru-ime serve [--port 8876] [--demo-rules] [--dictionary file.tsv]\n  kaeru-ime convert はし [--context ご飯を食べる] [--demo-rules]\n  kaeru-ime jsonl [--dictionary file.tsv]\n  kaeru-ime bench\n  kaeru-ime mozc-import snapshot.json [--segment 0] [--context text]\n\nOptional, unvalidated local CPU model adapter:\n  --llama-cli /absolute/path/to/llama-cli --model /absolute/path/model.gguf\n  --zenz (use native zenz v3.2 prompt; requires llama-completion)\n  --zenz-tokenizer-compat (EXPERIMENTAL explicit gpt-2 metadata override)\n  --budget-ms 30 (default; model cold-start will usually time out)\n\nHistory is off by default, session-memory only. No network inference. No OS settings changed.");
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
    if args.iter().any(|a| a == "--zenz-tokenizer-compat") {
        if !args.iter().any(|a| a == "--zenz") {
            return Err("--zenz-tokenizer-compat requires --zenz".into());
        }
        eprintln!("EXPERIMENT: overriding GGUF pre-tokenizer to gpt-2. Tokenizer equivalence is not fully certified.");
    }
    let budget = val(args, "--budget-ms")
        .unwrap_or("30")
        .parse::<u64>()
        .map_err(|_| "invalid budget")?;
    if budget == 0 || budget > 10000 {
        return Err("budget must be 1..10000 ms".into());
    }
    let model: Option<Box<dyn Reranker>> = if let Some(cli) = val(args, "--llama-cli") {
        if args.iter().any(|a| a == "--demo-rules") {
            return Err("choose either demo rules or real local model".into());
        }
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
    Ok(Engine::new(dict, model, Duration::from_millis(budget)))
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
        Some("serve") => {
            let port = val(&args, "--port")
                .unwrap_or("8876")
                .parse::<u16>()
                .map_err(|_| "invalid port")?;
            kaeru_ime::server::serve(make_engine(&args)?, port)
        }
        Some("convert") => {
            let reading = args
                .get(1)
                .filter(|s| !s.starts_with("--"))
                .ok_or("reading required")?;
            let mut engine = make_engine(&args)?;
            let base = engine.submit(Request {
                reading: reading.into(),
                context: val(&args, "--context").unwrap_or("").into(),
                kind: InputKind::Normal,
                private: false,
            })?;
            emit_json(&base)?;
            if engine.model_name != "disabled" {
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
                val(&args, "--context").unwrap_or("").into(),
                kind.clone(),
                args.iter().any(|s| s == "--private"),
            )?;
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
            use std::io::{BufRead, Read};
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
