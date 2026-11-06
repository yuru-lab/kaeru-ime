//! Synthetic contract tests. Actual Mozc observations live in artifacts/mozc_*.
use serde_json::Value;
use std::process::Command;

fn invoke(args: &[&str]) -> Vec<Value> {
    let path = format!(
        "{}/tests/fixtures/native_snapshot_synthetic.json",
        env!("CARGO_MANIFEST_DIR")
    );
    let out = Command::new(env!("CARGO_BIN_EXE_kaeru-ime"))
        .args(["mozc-import", &path])
        .args(args)
        .output()
        .unwrap();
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
    let out = invoke(&[]);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["candidate_order"], serde_json::json!([0, 1, 2]));
}
#[test]
fn native_demo_projection_is_async() {
    let out = invoke(&[
        "--demo-rules",
        "--context",
        "ご飯を食べる",
        "--budget-ms",
        "500",
    ]);
    assert_eq!(out.len(), 2);
    assert_eq!(out[0]["phase"], "base");
    assert_eq!(out[1]["candidate_order"], serde_json::json!([1, 0, 2]));
    assert_eq!(out[1]["selected_text"], "箸");
}
#[test]
fn private_has_no_model_update() {
    let out = invoke(&["--demo-rules", "--context", "ご飯を食べる", "--private"]);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0]["candidate_order"], serde_json::json!([0, 1, 2]));
}
#[test]
fn sensitive_has_no_candidate_content() {
    let out = invoke(&["--demo-rules", "--sensitive"]);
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
