//! Persistent JSONL harness for real native candidates and asynchronous ranking.
//! This is a local stdin/stdout harness, not an OS input-method session server.
use crate::dictionary::Dictionary;
use crate::engine::Engine;
use crate::native::NativeConversion;
use crate::resident::{ModelStats, MozcWorker, ResidentZenz};
use crate::{validate_request, InputKind, Request, Snapshot};
use serde::Deserialize;
use serde_json::json;
use std::io::{BufRead, Read, Write};
use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

pub struct Config {
    pub mozc_worker: PathBuf,
    pub mozc_data: PathBuf,
    pub profile_root: PathBuf,
    pub resident_worker: Option<PathBuf>,
    pub model: Option<PathBuf>,
    pub tokenizer_compat: bool,
    pub model_budget: Duration,
    pub mozc_budget: Duration,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Convert {
        request_id: u64,
        reading: String,
        #[serde(default)]
        context: String,
        #[serde(default)]
        kind: InputKind,
        #[serde(default)]
        private: bool,
        #[serde(default)]
        segment: usize,
    },
    Cancel,
    Stats,
    Shutdown,
}
struct Active {
    request_id: u64,
    conversion: NativeConversion,
    segment: usize,
    revision: u64,
    start: Instant,
}
fn emit(value: &serde_json::Value) -> Result<(), String> {
    let mut stdout = std::io::stdout().lock();
    serde_json::to_writer(&mut stdout, value).map_err(|_| "pipeline output failed")?;
    stdout
        .write_all(b"\n")
        .and_then(|_| stdout.flush())
        .map_err(|_| "pipeline output failed".into())
}
fn emit_conversion(active: &Active, snapshot: &Snapshot, initial: bool) -> Result<(), String> {
    let order = active.conversion.project(active.segment, snapshot)?;
    let full_text: String = active
        .conversion
        .segments
        .iter()
        .enumerate()
        .map(|(i, s)| {
            if i == active.segment {
                order.selected_text.as_deref().unwrap_or("")
            } else {
                &s.candidates[0].text
            }
        })
        .collect();
    let mut event = json!({"event":"conversion", "request_id":active.request_id,
        "terminal":snapshot.detail != "reranking_pending", "order":order,
        "full_text":full_text, "elapsed_us":active.start.elapsed().as_micros() as u64});
    if initial {
        event["native"] =
            serde_json::to_value(&active.conversion).map_err(|_| "native serialization failed")?;
    }
    emit(&event)
}
fn poll_active(engine: &mut Engine, active: &mut Option<Active>) -> Result<(), String> {
    if let Some(a) = active.as_ref() {
        if let Some(update) = engine.poll(a.revision) {
            if update.detail != "reranking_pending" {
                emit_conversion(a, &update, false)?;
                *active = None;
            }
        }
    }
    Ok(())
}
fn stats(mozc: &MozcWorker, model: &Option<Arc<ModelStats>>) -> serde_json::Value {
    json!({"event":"stats", "mozc":{"pid":mozc.pid(), "requests":mozc.requests_sent,
        "restarts":mozc.restarts,"startup_us":mozc.startup_us},
        "model":model.as_ref().map(|s| s.snapshot())})
}

pub fn run(config: Config) -> Result<(), String> {
    if config.model_budget.is_zero()
        || config.model_budget > Duration::from_secs(10)
        || config.mozc_budget.is_zero()
        || config.mozc_budget > Duration::from_secs(10)
    {
        return Err("pipeline budgets must be 1..10000 ms".into());
    }
    let start = Instant::now();
    let mut mozc = MozcWorker::new(&config.mozc_worker, &config.mozc_data, &config.profile_root)?;
    let resident = match (&config.resident_worker, &config.model) {
        (Some(worker), Some(model)) => {
            Some(ResidentZenz::new(worker, model, config.tokenizer_compat)?)
        }
        (None, None) if !config.tokenizer_compat => None,
        _ => return Err("resident worker and model must be configured together".into()),
    };
    let model_stats = resident.as_ref().map(|r| r.stats.clone());
    let mut engine = Engine::new(
        Dictionary::demo(),
        resident.map(|r| Box::new(r) as Box<dyn crate::model::Reranker>),
        config.model_budget,
    );
    emit(
        &json!({"event":"ready","protocol_version":1,"pid":std::process::id(),
        "startup_us": start.elapsed().as_micros() as u64, "workers":stats(&mozc, &model_stats),
        "model_budget_ms":config.model_budget.as_millis(),"mozc_budget_ms":config.mozc_budget.as_millis()}),
    )?;
    // At most eight parsed commands plus one bounded input line. Backpressure on
    // stdin is intentional. A blocked stdin reader is detached only at process exit.
    let (tx, rx) = mpsc::sync_channel(8);
    std::thread::spawn(move || {
        let input = std::io::stdin();
        let mut input = input.lock();
        loop {
            let mut bytes = Vec::new();
            let count = match (&mut input).take(16385).read_until(b'\n', &mut bytes) {
                Ok(0) => return,
                Ok(count) => count,
                Err(_) => {
                    let _ = tx.send(Err("pipeline input failed"));
                    return;
                }
            };
            if count > 16384 {
                let _ = tx.send(Err("JSONL line exceeds 16 KiB"));
                return;
            }
            let command =
                serde_json::from_slice::<Command>(&bytes).map_err(|_| "invalid pipeline command");
            if tx.send(command).is_err() {
                return;
            }
        }
    });
    let mut active: Option<Active> = None;
    let mut last_id = 0u64;
    let mut eof = false;
    loop {
        // Admit one command before polling. Poll after non-mutating traffic too,
        // so stats/invalid-command floods cannot starve deadlines. Once a newer
        // conversion is admitted, the previous request can never emit again.
        let command = if eof {
            None
        } else {
            match rx.recv_timeout(Duration::from_millis(1)) {
                Ok(command) => Some(command),
                Err(mpsc::RecvTimeoutError::Timeout) => None,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    eof = true;
                    None
                }
            }
        };
        if let Some(command) = command {
            match command {
                Err(error) => emit(&json!({"event":"error","detail":error}))?,
                Ok(Command::Shutdown) => break,
                Ok(Command::Stats) => emit(&stats(&mozc, &model_stats))?,
                Ok(Command::Cancel) => {
                    engine.cancel_current();
                    let id = active.take().map(|a| a.request_id);
                    emit(&json!({"event":"cancelled","request_id":id}))?;
                }
                Ok(Command::Convert {
                    request_id,
                    reading,
                    context,
                    kind,
                    private,
                    segment,
                }) => {
                    if request_id == 0 || request_id <= last_id {
                        emit(
                            &json!({"event":"error","request_id":request_id,"detail":"request_id must increase and be nonzero"}),
                        )?;
                        poll_active(&mut engine, &mut active)?;
                        continue;
                    }
                    last_id = request_id;
                    engine.cancel_current();
                    active = None;
                    let request = Request {
                        reading,
                        context,
                        kind,
                        private,
                    };
                    if validate_request(&request).is_err() {
                        emit(
                            &json!({"event":"error","request_id":request_id,"detail":"invalid conversion input"}),
                        )?;
                        continue;
                    }
                    if request.kind != InputKind::Normal {
                        emit(
                            &json!({"event":"conversion","request_id":request_id,"terminal":true,
                            "phase":"suppressed","detail":"sensitive_input_excluded"}),
                        )?;
                        continue;
                    }
                    let begin = Instant::now();
                    let conversion = match mozc.convert(
                        request_id,
                        &request,
                        16,
                        config.mozc_budget,
                    ) {
                        Ok(conversion) => conversion,
                        Err(_) => {
                            // Never relabel a handcrafted candidate as a real native fallback.
                            emit(
                                &json!({"event":"error","request_id":request_id,"detail":"native_conversion_unavailable",
                                "elapsed_us":begin.elapsed().as_micros() as u64}),
                            )?;
                            continue;
                        }
                    };
                    let prepared = (|| {
                        let request = conversion.request(
                            segment,
                            request.context,
                            request.kind,
                            request.private,
                        )?;
                        let candidates = conversion.model_candidates(segment)?;
                        engine.submit_external(request, candidates)
                    })();
                    match prepared {
                        Ok(base) => {
                            let a = Active {
                                request_id,
                                conversion,
                                segment,
                                revision: base.revision,
                                start: begin,
                            };
                            emit_conversion(&a, &base, true)?;
                            if base.detail == "reranking_pending" {
                                active = Some(a);
                            }
                        }
                        Err(_) => emit(
                            &json!({"event":"error","request_id":request_id,"detail":"invalid native projection"}),
                        )?,
                    }
                }
            }
        }
        poll_active(&mut engine, &mut active)?;
        if eof && active.is_none() {
            break;
        }
    }
    engine.cancel_current();
    drop(engine); // cancel, stop, and reap resident model before reporting shutdown
    drop(mozc); // stop native process before cleaning its isolated profile
    emit(&json!({"event":"shutdown"}))
}
