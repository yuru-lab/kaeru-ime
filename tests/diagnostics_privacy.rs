use kaeru_ime::dictionary::Dictionary;
use kaeru_ime::engine::Engine;
use kaeru_ime::ibus::{handle_stdio_command_json, IbusBridge};
use kaeru_ime::interaction::Session;
use serde_json::json;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

fn scratch() -> PathBuf {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("kaeru-diag-{}-{nonce}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    dir
}

fn logs(dir: &Path) -> String {
    fs::read_dir(dir.join("logs"))
        .expect("expected logs/ beside the test config, check resident logger initialization")
        .map(|file| fs::read_to_string(file.unwrap().path()).unwrap())
        .collect()
}

#[test]
fn typed_text_never_reaches_the_log() {
    // Sibling tests spawn processes that can inherit a locked log descriptor until exec.
    // Keep this writer isolated so a nonblocking lock cannot drop an event under test.
    if std::env::var_os("KAERU_TEST_LOG_WRITER").is_none() {
        let test = "typed_text_never_reaches_the_log";
        let output = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test])
            .env("KAERU_TEST_LOG_WRITER", "1")
            .output()
            .expect("failed to start the isolated diagnostic log test");
        assert!(
            output.status.success() && String::from_utf8_lossy(&output.stdout).contains(test),
            "expected {test} to run and pass in isolation, check child output: {output:?}"
        );
        return;
    }
    let dir = scratch();
    fs::create_dir(dir.join("logs")).unwrap();
    kaeru_ime::diag_log::init(kaeru_ime::diag_log::LogInit {
        dir: dir.join("logs"),
        slow_conversion_ms: 0,
    });
    let mut bridge = IbusBridge::new(Session::new(Engine::new(
        Dictionary::demo(),
        None,
        Duration::from_millis(30),
    )));
    let mut candidates = Vec::new();
    let mut candidate_id = None;
    for key in b"kanaria  " {
        let action = handle_stdio_command_json(
            &mut bridge,
            &json!({"type":"key_event","keyval":key,"context_id":"kanaria"}).to_string(),
        )
        .unwrap()
        .unwrap();
        candidate_id = action["lookup"]["candidate_id"].as_u64();
        candidates.extend(
            action["lookup"]["candidates"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s.as_str().unwrap().to_owned()),
        );
    }
    assert!(
        !candidates.is_empty(),
        "two spaces should open the candidate menu"
    );
    let commit = handle_stdio_command_json(
        &mut bridge,
        &json!({"type":"candidate_clicked","context_id":"kanaria","index":0,
            "candidate_id":candidate_id.expect("visible candidates must identify their view")
        })
        .to_string(),
    )
    .unwrap()
    .unwrap();
    assert!(
        candidates.iter().any(|s| commit["commit_text"] == *s),
        "expected a returned candidate to be committed, got {commit}"
    );
    handle_stdio_command_json(
        &mut bridge,
        r#"{"type":"set_surrounding_text","context_id":"kanaria","text":"kanaria","cursor_pos":7}"#,
    )
    .unwrap();
    handle_stdio_command_json(
        &mut bridge,
        r#"{"type":"candidate_clicked","index":"kanaria"}"#,
    )
    .unwrap_err();
    // A file in place of the parent directory forces every store write to fail.
    let blocked = dir.join("kanaria");
    fs::write(&blocked, "").unwrap();
    let path = blocked.join("config.json");
    kaeru_ime::config::update_config(&path, &Default::default(), &Default::default()).unwrap_err();
    kaeru_ime::learning::reset_learning(&path, 0).unwrap_err();
    kaeru_ime::stats::save_stats(&path, &Default::default()).unwrap_err();
    let log = logs(&dir);
    for store in ["config", "learning", "stats"] {
        assert!(
            log.lines()
                .any(|line| line.contains(&format!("store_write_failed store={store} cause="))),
            "expected the failed {store} write and cause in the session log, got {log}"
        );
    }
    for event in ["slow_conversion", "request_failed", "cause=invalid_command"] {
        assert!(
            log.contains(event),
            "expected {event} in the session log, got {log:?}"
        );
    }
    for text in ["kanaria", "かなりあ", "カナリア"]
        .into_iter()
        .chain(candidates.iter().map(String::as_str))
    {
        assert!(
            !log.contains(text),
            "diagnostic privacy violation, remove candidate or input {text:?} from log"
        );
    }
    fs::remove_dir_all(dir).unwrap();
}

fn stdio(config: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_kaeru-ime"));
    cmd.env("KAERU_IME_CONFIG", config).arg("ibus-stdio");
    cmd
}

#[test]
fn resident_reports_only_codes_and_demo_stays_off() {
    let dir = scratch();
    let cfg = dir.join("config.json");
    assert!(stdio(&cfg)
        .arg("--demo-rules")
        .output()
        .unwrap()
        .status
        .success());
    assert!(
        !dir.join("logs").exists(),
        "plain stdio must not start the resident logger"
    );
    fs::write(&cfg, "kanaria").unwrap();
    let mut child = stdio(&cfg)
        .arg("--user-config")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    writeln!(input, "{}", json!({"type":"focus_in"})).unwrap();
    writeln!(
        input,
        "{}",
        json!({"type":"candidate_clicked","index":"kanaria"})
    )
    .unwrap();
    drop(input);
    let output = child.wait_with_output().unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(output.stderr).unwrap().trim(),
        "invalid_command"
    );
    let log = logs(&dir);
    for event in [
        "process_start",
        "config_reload",
        "cause=invalid_config",
        "ready",
        "request_failed",
        "process_exit code=1",
    ] {
        assert!(
            log.contains(event),
            "expected {event} in resident failure log, got {log}"
        );
    }
    assert_eq!(
        log.matches("cause=invalid_config").count(),
        1,
        "each retry of the same bad config must not reveal input timing"
    );
    assert!(!log.contains("kanaria"));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn startup_failure_names_the_asset_before_ready() {
    let dir = scratch();
    let output = stdio(&dir.join("config.json"))
        .args(["--user-config", "--model-dir", "kanaria", "--lexicon-dir"])
        .arg(&dir)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(output.stderr).unwrap().trim(),
        "file_missing"
    );
    let log = logs(&dir);
    assert!(
        log.lines()
            .any(|s| s.contains("step=kanji_lexicon") && s.contains("cause=file_missing")),
        "expected a missing kanji lexicon diagnosis, got {log}"
    );
    assert!(!log.contains("ready") && !log.contains("kanaria"));
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn invalid_bootstrap_path_is_reported_before_ready() {
    let dir = scratch();
    // Exceed NAME_MAX while keeping the parent and its logs/ writable.
    let output = stdio(&dir.join("x".repeat(300)))
        .arg("--user-config")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "a failed bootstrap read must not stop input"
    );
    let log = logs(&dir);
    assert!(
        log.contains("config_reload outcome=failed cause=io:invalid_filename") && log.contains("ready"),
        "expected bootstrap failure and successful startup in {log}"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn panic_reports_location_only() {
    if let Some(dir) = std::env::var_os("KAERU_TEST_PANIC_DIR") {
        kaeru_ime::diag_log::install_panic_hook();
        kaeru_ime::diag_log::init(kaeru_ime::diag_log::LogInit {
            dir: PathBuf::from(dir).join("logs"),
            slow_conversion_ms: 0,
        });
        panic!("kanaria");
    }
    let dir = scratch();
    let output = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "panic_reports_location_only", "--nocapture"])
        .env("KAERU_TEST_PANIC_DIR", &dir)
        .output()
        .unwrap();
    assert!(!output.status.success(), "expected child to panic");
    assert_eq!(
        output.stderr, b"",
        "panic hook must suppress payload on stderr"
    );
    let log = logs(&dir);
    assert!(
        log.contains("panic file=diagnostics_privacy.rs line=") && !log.contains("kanaria"),
        "expected only the panic source location in {log}"
    );
    fs::remove_dir_all(dir).unwrap();
}

#[cfg(unix)]
#[test]
fn dictionary_symlink_loop_has_a_specific_cause() {
    let dir = scratch();
    let link = dir.join("kanaria");
    std::os::unix::fs::symlink(&link, &link).unwrap();
    let output = stdio(&dir.join("config.json"))
        .args(["--user-config", "--dictionary"])
        .arg(link)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(output.stderr).unwrap().trim(),
        "io:filesystem_loop"
    );
    let log = logs(&dir);
    assert!(
        log.contains("step=dictionary outcome=failed cause=io:filesystem_loop"),
        "expected a dictionary link loop in {log}"
    );
    assert!(!log.contains("kanaria"));
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn reconversion_failures_distinguish_length_and_control_characters() {
    for (text, code) in [
        ("あ".repeat(257), "reading_too_long"),
        ("かな\tりあ".to_owned(), "control_character"),
    ] {
        let dir = scratch();
        let mut child = stdio(&dir.join("config.json"))
            .arg("--user-config")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let command = json!({"type":"reconvert","text":text});
        writeln!(child.stdin.take().unwrap(), "{command}").unwrap();
        let output = child.wait_with_output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert_eq!(String::from_utf8(output.stderr).unwrap().trim(), code);
        let log = logs(&dir);
        assert!(
            log.contains(&format!("op=reconvert cause={code}")) && !log.contains(['あ', 'か']),
            "expected only a specific reconversion cause {code} in {log}"
        );
        fs::remove_dir_all(dir).unwrap();
    }
}
