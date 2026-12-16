# A bug report carries what happened, and never what was typed

**Goal**: a person filing an issue presses "診断情報をコピー" in Kaeru Settings and pastes
one block: versions, OS, a launch self-test and the log tail. The person fixing it sees
which step failed and how long things took, including a launch the OS refused, as in #4
([requirements/diagnostics.md](../requirements/diagnostics.md)).

**Owner's constraints** ([issue #9](https://github.com/yuru-lab/kaeru-ime/issues/9)):
- "ローカルのファイルにだけ保存する。古いものは自動で消す"
- "記録してよいのは、イベントの種類・長さ・所要時間・エラーだけ"
- "入力文字・候補・キーは記録しない（型で渡せないようにする）"
- "設定アプリに「診断情報をコピー」を付ける … バージョン、OS、ログの末尾 … エンジンの起動テスト（#4 のような起動失敗も拾う）"
- "対象外: ログの自動送信 / クラッシュダンプ"

**Out of scope**: sending logs; crash dumps; logging inside the Windows TSF DLL and the
macOS IMK host (they run inside other processes; the self-test covers a refused launch of
the IMK host); changing `KAERU_TRACE`.

**Design** (the living docs hold it: [requirements/diagnostics.md](../requirements/diagnostics.md),
[rules/diagnostic-privacy.md](../rules/diagnostic-privacy.md),
[models/diagnostics-self-test.md](../models/diagnostics-self-test.md)):

- *Log*: `src/diag_log.rs` in the `kaeru-ime` crate, used by the resident modes and read
  by the settings app. One closed `LogEvent` enum; fields are numbers, durations, bools
  and fieldless enums; the writer's value type has no runtime-string variant. Errors enter
  as a cause enum, panics as file and line (a panic hook). Files: `logs/kaeru-<UTC date>.log`
  beside `config.json`, one line per event:
  `2026-12-16T01:02:03.456Z pid=4242 WARN request_failed op=key_event cause=invalid_command`.
  Each event opens, appends and closes the file under a mutex (events are rare: startup,
  failures, slow conversions), so the writer holds no state. At process start, files older
  than 7 days are deleted; a file that reaches 1 MiB gets one `log_capped` line and no
  more that day. No config path (demo mode) → no log. The engine crate does not log; the
  daemon logs what the engine returns (timings, route, fallback).
- *Events*: `process_start` (mode, version, OS, arch), `startup_step` (lexicon, llama
  library, model, graph, English, rescorer: ok / skipped / failed with cause, ms), `ready`,
  `config_reload`, `request_failed` (op, cause), `store_write_failed` (store, io kind),
  `slow_conversion` (route, reading length, candidate count, ms, AI outcome; only above a
  threshold, since `stats.json` already counts the rest), `ipc` (Windows pipe client
  connect / disconnect / error), `panic` (file, line), `process_exit` (code). The existing
  `eprintln!` calls in the resident modes are replaced by these.
- *Self-test*: `kaeru-ime self-test <the launcher's engine args>` loads each asset in the
  order `make_neural_engine` does, converts a fixed built-in reading once, prints one JSON
  report line (version, OS, each step with outcome and ms) and exits 0 / 1; a watchdog
  thread ends it at its own limit. Each launcher takes `--self-test` (`-SelfTest`) and runs
  it in place of the resident mode, before anything that stops or starts a server.
  `KaeruIME --self-test` prints its version and exits before `IMKServer` starts.
- *Settings*: an async `run_self_test` command finds the launcher the OS runs (Linux: the
  IBus component's `<exec>`; macOS: the installed `KaeruIME.app`; Windows:
  `C:\ProgramData\KaeruIME\start-kaeru-server.ps1`), runs the probes in turn with a
  deadline, and a `diagnostic_text` builder assembles: versions, OS (name, version,
  arch), the settings allowlist, the self-test report (exit status, stderr tail), and the
  last 50 log lines, as Markdown in one fenced block with the home directory as `~`. The
  button sits in the "この端末の統計" section; after copying, the copied text is shown
  read-only below it, so the person sees what they paste.
- *Rejected*: the OS log facilities (each needs its own reader; none is one paste);
  redacting text from free-form lines (the leaks come from error and panic messages,
  [rules/diagnostic-privacy.md](../rules/diagnostic-privacy.md) G1, G2); a self-test inside
  the settings process (it would not see the launcher, its config or a refused binary);
  a log crate (`log` / `tracing`): their macros take format strings, which is the hole the
  type guard closes.

**Invariants**:
- No typed text, candidate, surrounding text, key, dictionary or history entry, error
  message or panic message reaches a log file or the diagnostic text.
- The self-test never stops, restarts or connects to the resident IME.
- Nothing is sent over the network.
- The log's total size stays bounded (7 days × 1 MiB per day, per writer process).

**Inventory** (by `grep -rn eprintln!`, `grep -rn standardError`, and the launcher and
settings sources):
- `src/main.rs` (CLI: `self-test`; panic hook; `process_start` / `process_exit`;
  `make_neural_engine` steps), `src/lib.rs` (module), new `src/diag_log.rs`.
- `src/ibus/linux_ffi.rs` (`eprintln!` at key-event error and ready),
  `src/ibus/controller.rs` (`eprintln!` at config load; config reload; slow conversion),
  `src/ibus/stdio.rs` (command parse failures), `src/tsf_server.rs` (`eprintln!` at
  listen; pipe events), `src/history.rs`, `src/stats.rs`, `src/config.rs` (write
  failures; log dir resolver beside `default_config_path()`).
- `platforms/linux/kaeru-ibus.sh`, `platforms/macos/kaeru-macos-engine.sh`,
  `platforms/windows/scripts/start-kaeru-server.ps1` (`--self-test` / `-SelfTest`),
  `platforms/macos/KaeruIME/main.swift` (`--self-test`).
- `apps/kaeru-settings/src-tauri/src/lib.rs` (`run_self_test`, `diagnostic_text`),
  `apps/kaeru-settings/src/main.ts` (button and preview).
- `tests/diagnostics_privacy.rs` (new), `docs/architecture/overview.md` (*Data*: the log
  files; *Failure*: the self-test), `README.md` / `README.en.md` (how to report a bug).

**Evidence**:
- No log exists; errors go to stderr: [src/main.rs#L477-L482](https://github.com/yuru-lab/kaeru-ime/blob/d6e9d92976d1468638da627756a18e9300742b5b/src/main.rs#L477-L482),
  [linux_ffi.rs#L542-L545](https://github.com/yuru-lab/kaeru-ime/blob/d6e9d92976d1468638da627756a18e9300742b5b/src/ibus/linux_ffi.rs#L542-L545),
  [controller.rs#L292](https://github.com/yuru-lab/kaeru-ime/blob/d6e9d92976d1468638da627756a18e9300742b5b/src/ibus/controller.rs#L292),
  [tsf_server.rs#L111](https://github.com/yuru-lab/kaeru-ime/blob/d6e9d92976d1468638da627756a18e9300742b5b/src/tsf_server.rs#L111).
- Error and panic messages carry input: [rules/diagnostic-privacy.md](../rules/diagnostic-privacy.md) G1, G2
  (commands and output there).
- #4's cause was found only by reading the release binaries' `LC_BUILD_VERSION`:
  [#4 comment](https://github.com/yuru-lab/kaeru-ime/issues/4#issuecomment-7758022504).
- Where the launchers are and what they do: [requirements/diagnostics.md](../requirements/diagnostics.md) G4, G5;
  [models/diagnostics-self-test.md](../models/diagnostics-self-test.md) G1, G2.

**Acceptance tests** (each written first and seen failing on main for the reason given):
1. `typed_text_never_reaches_the_log` (`tests/diagnostics_privacy.rs`): with
   `KAERU_IME_CONFIG` in a temp dir and the slow-conversion threshold at zero, a session
   over `handle_stdio_command_json` types the canary `kanaria`, converts, picks a
   candidate, commits, sends surrounding text with the canary, and sends a malformed
   command with the canary in a wrong-typed field. The log dir has at least one
   `slow_conversion` and one `request_failed` line, and no line holds `kanaria`,
   `かなりあ`, `カナリア` or any returned candidate. Fails on main: no log file exists.
2. `log_event_rejects_text` (doctest, `compile_fail`): building a log event field from a
   `String`. Fails on main: the module does not exist (the doctest is added with the
   module, and shown to compile once the field type is widened to `String`).
3. `old_logs_are_deleted_and_size_is_capped` (`src/diag_log.rs`): a file dated 8 days
   back is deleted at start, one dated 6 days back is kept; writes past the cap leave one
   `log_capped` line. Fails on main: nothing deletes or caps.
4. `self_test_reports_the_failed_step` (`tests/diagnostics_privacy.rs` or `tests/protocol.rs`):
   `kaeru-ime self-test --llama-dylib <missing> --model <any> --lexicon-dir <demo>` exits 1
   with a JSON report whose failed step is `llama_library`; with a limit of 0 the failed
   step is `deadline`. Fails on main: `self-test` is an unknown command.
5. `self_test_runner_reports_signal_timeout_and_busy` (settings crate, Unix): a probe that
   kills itself with `SIGABRT` (as dyld does) is reported with the signal and its stderr
   tail; a probe sleeping past the limit is `timed_out` and reaped; a second run during
   one returns `already_running`. Fails on main: no runner.
6. `diagnostic_text_has_every_section_and_no_user_text` (settings crate): with the canary
   in the user dictionary, a style rule, `history.json`, `suggestions.json` and
   `inline_prediction_excluded_apps`, the text has the version, OS, settings, self-test
   and log sections, no canary, and no home directory path. Fails on main: no builder.
7. `windows_self_test_branch_precedes_stop_process` (script text check in
   `scripts/run-all-tests.sh`' Python tests): in `start-kaeru-server.ps1` the `SelfTest`
   branch exits before the first `Stop-Process`. Fails on main: no branch.

**Slices**:
1. **The daemon writes a private log** (tests 1–3): `diag_log`, events in the resident
   modes, panic hook, retention, `eprintln!` calls replaced, `overview.md` *Data*.
   Independently useful: a developer can ask for the log file today.
2. **"診断情報をコピー" with a launch self-test** (tests 4–7), depends on 1: `self-test`
   subcommand, launcher flags, `KaeruIME --self-test`, settings runner, text builder,
   button, `overview.md` *Failure*, README bug-report section; deletes this plan.

**Limits**:
- macOS and Windows builds and runs are not possible on this Linux host: the
  `KaeruIME --self-test` exit on a refused launch, the macOS clipboard, and the Windows
  launcher branch are unverified until run on those OSes. A run of the v0.1.0 macOS
  bundle's self-test on macOS 14 settles the #4 case (owner, by hand); CI's
  `rust-macos` and `rust-windows` jobs cover the Rust parts.
- Clipboard from the Tauri webview (`navigator.clipboard.writeText`) on WebKitGTK is
  unverified; slice 2 uses it or Tauri's clipboard plugin, whichever works on all
  three OSes.
- The self-test loads a second copy of the model while the IME runs: memory peaks for a
  few seconds (unmeasured).

**Open decisions**: none.
