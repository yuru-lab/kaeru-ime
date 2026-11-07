//! Synthetic contract tests. Actual Mozc observations live in artifacts/mozc_*.
use serde_json::Value;
use std::io::Write;
use std::process::{Command, Output, Stdio};

fn run(args: &[&str], input: &[u8]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_kaeru-ime"))
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Rejection can close stdin before an intentionally oversized test input finishes.
    let _ = child.stdin.take().unwrap().write_all(input);
    child.wait_with_output().unwrap()
}

fn invoke(args: &[&str], context: &str) -> Vec<Value> {
    let path = format!(
        "{}/tests/fixtures/native_snapshot_synthetic.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let mut options = vec!["mozc-import", &path];
    options.extend_from_slice(args);
    let out = run(&options, context.as_bytes());
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}
#[test]
fn native_baseline_preserves_indices() {
    let out = invoke(&[], "");
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["candidate_order"], serde_json::json!([0, 1, 2]));
}
#[test]
fn native_demo_projection_is_async() {
    let out = invoke(
        &["--demo-rules", "--context-stdin", "--budget-ms", "500"],
        "ご飯を食べる",
    );
    assert_eq!(out.len(), 2);
    assert_eq!(out[0]["phase"], "base");
    assert_eq!(out[1]["candidate_order"], serde_json::json!([1, 0, 2]));
    assert_eq!(out[1]["selected_text"], "箸");
}
#[test]
fn private_has_no_model_update() {
    let out = invoke(
        &["--demo-rules", "--context-stdin", "--private"],
        "ご飯を食べる",
    );
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["candidate_order"], serde_json::json!([0, 1, 2]));
}
#[test]
fn sensitive_has_no_candidate_content() {
    let out = invoke(&["--demo-rules", "--sensitive"], "");
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["phase"], "suppressed");
    assert_eq!(out[0]["candidate_order"], serde_json::json!([]));
    assert!(out[0]["selected_text"].is_null());
    assert!(!out[0].to_string().contains("橋"));
}

#[test]
fn malformed_native_snapshot_cli_rejects() {
    let path = format!("{}/Cargo.toml", env!("CARGO_MANIFEST_DIR"));
    let out = Command::new(env!("CARGO_BIN_EXE_kaeru-ime"))
        .args(["mozc-import", &path])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
}
#[test]
fn invalid_segment_cli_rejects() {
    let path = format!(
        "{}/tests/fixtures/native_snapshot_synthetic.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let out = Command::new(env!("CARGO_BIN_EXE_kaeru-ime"))
        .args(["mozc-import", &path, "--segment", "1"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(out.stdout.is_empty());
}

#[test]
fn convert_reads_one_request_from_stdin() {
    let out = run(
        &["convert", "--demo-rules", "--budget-ms", "500"],
        br#"{"reading":"\u306f\u3057","context":"\u3054\u98ef\u3092\u98df\u3079\u308b"}"#,
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let lines: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["phase"], "base");
    assert_eq!(lines[1]["candidates"][0]["text"], "箸");
}

#[test]
fn convert_preserves_input_scope_from_json() {
    for scope in ["password", "pin", "sensitive"] {
        let request = serde_json::json!({"reading":"公開の合成カナリア", "context":"合成の文脈", "kind":scope});
        let out = run(&["convert", "--demo-rules"], request.to_string().as_bytes());
        assert!(out.status.success());
        let response: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(response["phase"], "suppressed");
        assert_eq!(response["candidates"], serde_json::json!([]));
        assert!(!String::from_utf8_lossy(&out.stdout).contains("合成"));
    }
    let out = run(
        &["convert", "--demo-rules"],
        serde_json::json!({"reading":"はし", "context":"ご飯を食べる", "private":true})
            .to_string()
            .as_bytes(),
    );
    assert!(out.status.success());
    assert_eq!(String::from_utf8(out.stdout).unwrap().lines().count(), 1);
}

#[test]
fn convert_rejects_invalid_or_multiple_requests() {
    for input in [
        b"".as_slice(),
        b"{}",
        b"[]",
        b"{\"reading\":123}",
        b"{\"reading\":\"a\"} {\"reading\":\"b\"}",
        b"{\"reading\":\"a\",\"extra\":true}",
        b"\xff",
    ] {
        let out = run(&["convert"], input);
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn convert_enforces_byte_and_character_limits() {
    let mut exact = br#"{"reading":"a"}"#.to_vec();
    exact.resize(16 * 1024, b' ');
    assert!(run(&["convert"], &exact).status.success());
    exact.push(b' ');
    assert!(!run(&["convert"], &exact).status.success());
    for request in [
        serde_json::json!({"reading":"あ".repeat(129)}),
        serde_json::json!({"reading":"はし", "context":"あ".repeat(257)}),
    ] {
        let out = run(&["convert"], request.to_string().as_bytes());
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn legacy_text_arguments_are_rejected_without_echo() {
    let path = format!(
        "{}/tests/fixtures/native_snapshot_synthetic.json",
        env!("CARGO_MANIFEST_DIR")
    );
    for args in [
        vec!["convert", "PUBLIC_SYNTHETIC_CANARY"],
        vec!["convert", "--context", "PUBLIC_SYNTHETIC_CANARY"],
        vec!["convert", "--context=PUBLIC_SYNTHETIC_CANARY"],
        vec!["mozc-import", &path, "--context", "PUBLIC_SYNTHETIC_CANARY"],
        vec!["jsonl", "--context", "PUBLIC_SYNTHETIC_CANARY"],
    ] {
        let out = run(&args, br#"{"reading":"a"}"#);
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("PUBLIC_SYNTHETIC_CANARY"));
    }
}

#[test]
fn context_stdin_is_bounded_and_utf8() {
    let path = format!(
        "{}/tests/fixtures/native_snapshot_synthetic.json",
        env!("CARGO_MANIFEST_DIR")
    );
    for input in [
        vec![b'a'; 1025],
        "あ".repeat(257).into_bytes(),
        vec![0xff],
        vec![0],
    ] {
        let out = run(&["mozc-import", &path, "--context-stdin"], &input);
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
    }
    assert!(run(
        &["mozc-import", &path, "--context-stdin"],
        "𠮷".repeat(256).as_bytes()
    )
    .status
    .success());
}

#[test]
fn model_options_require_one_explicit_adapter() {
    for args in [
        vec!["--resident-worker", "missing"],
        vec!["--resident-worker", "missing", "--demo-rules"],
        vec!["--resident-worker", "missing", "--llama-cli", "missing"],
        vec!["--model", "missing"],
        vec!["--zenz-tokenizer-compat"],
        vec!["--zenz"],
        vec!["--resident-worker"],
        vec!["--budget-ms", "30", "--budget-ms", "40"],
    ] {
        let mut options = vec!["convert"];
        options.extend(args);
        let out = run(&options, br#"{"reading":"a"}"#);
        assert!(!out.status.success());
        assert!(out.stdout.is_empty());
    }
}
