//! Opt-in native integration tests. Only public, synthetic input and isolated
//! temporary Mozc profiles are used. Run with --ignored --test-threads=1.
use kaeru_ime::{
    dictionary::Dictionary,
    engine::Engine,
    model::Reranker,
    resident::{MozcWorker, ResidentZenz},
    Candidate, InputKind, Request,
};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}
fn request() -> Request {
    Request {
        reading: "はし".into(),
        context: "ご飯を食べる".into(),
        kind: InputKind::Normal,
        private: false,
    }
}
fn candidates() -> Vec<Candidate> {
    ["橋", "箸", "端"]
        .into_iter()
        .map(|s| Candidate {
            text: s.into(),
            source: "external_ime".into(),
        })
        .collect()
}
fn texts() -> Vec<String> {
    candidates().into_iter().map(|c| c.text).collect()
}
fn model() -> ResidentZenz {
    ResidentZenz::new(
        &root().join(".experiments/resident_zenz/resident-zenz"),
        &root().join("models/zenz-v3.2-xsmall-Q5_K_M.gguf"),
        true,
    )
    .expect("build native model worker first")
}
fn mozc() -> MozcWorker {
    MozcWorker::new(
        &root().join(".experiments/mozc/bin/mozc_candidate_bridge"),
        &root().join(".experiments/mozc/bin/mozc.data"),
        &root().join(".experiments/resident-test-profiles"),
    )
    .expect("build native Mozc worker first")
}
fn wait_until(mut condition: impl FnMut() -> bool) {
    let start = Instant::now();
    while !condition() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "native worker condition timed out"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
}
#[cfg(target_os = "linux")]
fn assert_canary_absent(pid: u32, canary: &str) {
    let cmdline = std::fs::read(format!("/proc/{pid}/cmdline"))
        .expect("read only test-created child's command line");
    let absent = !cmdline
        .windows(canary.len())
        .any(|w| w == canary.as_bytes());
    assert!(absent, "synthetic canary absence check failed");
}
#[cfg(not(target_os = "linux"))]
fn assert_canary_absent(_: u32, _: &str) {}

#[test]
#[ignore = "requires locally built Mozc native artifacts"]
fn mozc_reuses_process_ids_and_matches_fresh_results() {
    let mut reused = mozc();
    let pid = reused.pid();
    let mut first = reused
        .convert(41, &request(), 8, Duration::from_secs(2))
        .unwrap();
    first.timings = None;
    for id in [42, 43, 44] {
        let mut next = reused
            .convert(id, &request(), 8, Duration::from_secs(2))
            .unwrap();
        next.timings = None;
        assert_eq!(first, next);
        assert_eq!(pid, reused.pid());
    }
    let mut fresh = mozc();
    let mut next = fresh
        .convert(41, &request(), 8, Duration::from_secs(2))
        .unwrap();
    next.timings = None;
    assert_eq!(first, next);
    assert_eq!(reused.requests_sent, 4);
    assert_eq!(reused.restarts, 0);
    assert_canary_absent(pid.unwrap(), &request().reading);
    let child = pid.unwrap();
    drop(reused);
    #[cfg(target_os = "linux")]
    assert!(
        !std::path::Path::new(&format!("/proc/{child}")).exists(),
        "test child was not reaped"
    );
}

#[test]
#[ignore = "requires locally built Mozc native artifacts"]
fn mozc_sensitive_gate_precedes_native_request() {
    let mut worker = mozc();
    let pid = worker.pid();
    for kind in [InputKind::Password, InputKind::Pin, InputKind::Sensitive] {
        let mut req = request();
        req.kind = kind;
        assert!(worker.convert(1, &req, 8, Duration::from_secs(2)).is_err());
        assert_eq!(worker.requests_sent, 0);
        assert_eq!(worker.pid(), pid);
    }
    let mut req = request();
    req.reading = "あ".repeat(129);
    assert!(worker.convert(1, &req, 8, Duration::from_secs(2)).is_err());
    assert_eq!(worker.requests_sent, 0);
    // Private mode still permits native conversion, but excludes model/history.
    let mut req = request();
    req.private = true;
    worker.convert(1, &req, 8, Duration::from_secs(2)).unwrap();
    assert_eq!(worker.requests_sent, 1);
}

#[test]
#[ignore = "requires locally built zenz worker and downloaded model"]
fn model_reuses_process_and_matches_fresh_results() {
    let mut reused = model();
    let pid = reused.stats.snapshot().pid;
    let first = reused.rank(&request(), &candidates(), Duration::from_secs(10));
    assert_eq!(
        reused.stats.snapshot().completed,
        1,
        "inference must complete even if generated text is safely rejected"
    );
    let second = reused.rank(&request(), &candidates(), Duration::from_secs(10));
    assert_eq!(first, second);
    assert_eq!(reused.stats.snapshot().pid, pid);
    assert_eq!(reused.stats.snapshot().completed, 2);
    assert_eq!(reused.stats.snapshot().requests, 2);
    assert_canary_absent(pid, &request().context);
    drop(reused);
    let mut fresh = model();
    let result = fresh.rank(&request(), &candidates(), Duration::from_secs(10));
    assert_eq!(fresh.stats.snapshot().completed, 1);
    assert_eq!(first, result);
}

#[test]
#[ignore = "requires locally built zenz worker and downloaded model"]
fn model_actual_timeout_recovers_for_next_request() {
    let mut worker = model();
    let mut req = request();
    req.context = "これは公開された合成の試験文です。".repeat(12);
    let start = Instant::now();
    assert!(worker
        .rank(&req, &candidates(), Duration::from_millis(1))
        .is_err());
    assert!(start.elapsed() < Duration::from_secs(2));
    assert_eq!(worker.stats.snapshot().requests, 1);
    assert_eq!(worker.stats.snapshot().timed_out, 1);
    let _ = worker.rank(&request(), &candidates(), Duration::from_secs(10));
    let stats = worker.stats.snapshot();
    assert_eq!(stats.requests, 2);
    assert_eq!(
        stats.completed, 1,
        "next native inference must complete, not fail due to stale ID/frame"
    );
}

#[test]
#[ignore = "requires locally built zenz worker and downloaded model"]
fn engine_native_privacy_supersede_and_cancel() {
    let worker = model();
    let stats = worker.stats.clone();
    let mut engine = Engine::new(
        Dictionary::demo(),
        Some(Box::new(worker)),
        Duration::from_secs(10),
    );
    for kind in [InputKind::Password, InputKind::Pin, InputKind::Sensitive] {
        let mut req = request();
        req.kind = kind;
        let s = engine.submit_external(req, texts()).unwrap();
        assert_eq!(s.phase, "suppressed");
        assert!(s.candidates.is_empty());
    }
    let mut private = request();
    private.private = true;
    let s = engine.submit_external(private, texts()).unwrap();
    assert_eq!(s.detail, "private_mode_model_and_history_disabled");
    std::thread::sleep(Duration::from_millis(20));
    assert_eq!(stats.snapshot().requests, 0);
    let mut long = request();
    long.context = "これは公開された合成の試験文です。".repeat(12);
    let old = engine.submit_external(long.clone(), texts()).unwrap();
    wait_until(|| stats.snapshot().requests == 1);
    let latest = engine.submit_external(request(), texts()).unwrap();
    assert!(engine.poll(old.revision).is_none());
    wait_until(|| engine.poll(latest.revision).unwrap().detail != "reranking_pending");
    assert!(engine.poll(old.revision).is_none());
    assert_eq!(stats.snapshot().requests, 2);
    assert!(
        stats.snapshot().cancelled >= 1,
        "superseded in-flight inference must be cancelled"
    );
    let cancelled = engine.submit_external(long, texts()).unwrap();
    wait_until(|| stats.snapshot().requests == 3);
    engine.cancel_current();
    assert!(engine.poll(cancelled.revision).is_none());
    wait_until(|| stats.snapshot().cancelled >= 2);
    let start = Instant::now();
    drop(engine);
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
#[ignore = "requires locally built zenz worker and downloaded model"]
fn model_direct_privacy_and_validation_gate_before_native_request() {
    let mut worker = model();
    let pid = worker.stats.snapshot().pid;
    let mut rejected = Vec::new();
    for kind in [InputKind::Password, InputKind::Pin, InputKind::Sensitive] {
        let mut req = request();
        req.kind = kind;
        rejected.push(req);
    }
    let mut private = request();
    private.private = true;
    rejected.push(private);
    let mut long_reading = request();
    long_reading.reading = "あ".repeat(129);
    rejected.push(long_reading);
    let mut long_context = request();
    long_context.context = "あ".repeat(257);
    rejected.push(long_context);
    let mut control = request();
    control.context = "synthetic\0canary".into();
    rejected.push(control);
    for req in rejected {
        assert!(worker
            .rank(&req, &candidates(), Duration::from_secs(1))
            .is_err());
        let stats = worker.stats.snapshot();
        assert_eq!(stats.requests, 0, "rejected data reached native worker");
        assert_eq!(stats.pid, pid);
        assert_eq!(stats.completed, 0);
        assert_eq!(stats.restarted, 0);
    }
}
