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
- "ログは読んだ人が原因がすぐに特定できるように" ([PR #16 comment](https://github.com/yuru-lab/kaeru-ime/pull/16#issuecomment-7768939941))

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
  failures, slow conversions), so the writer holds no state. Files older than 7 days are
  deleted at `init` and whenever a write creates a new day's file, so a process that runs
  for weeks prunes too; a file that reaches 1 MiB gets one `log_capped` line and no more
  that day. Logging is off until `diag_log::init(LogInit { dir, slow_conversion_ms })` is
  called, and only the resident modes that load the user config call it (`ibus`,
  `tsf-server`, `ibus-stdio --user-config`), with the directory taken from the bridge's
  `config.path()`, never from the bare resolver. So tests and `--demo-rules` runs write
  nothing to the developer's real config dir. The engine crate does not log; the daemon
  logs what the engine returns (timings, route, fallback).
- *Causes*: one `Cause` enum, specific enough to act on from the line alone
  (`file_missing`, `not_a_model_file`, `library_refused`, `lexicon_corrupt`,
  `invalid_command`, `io:<kind>`, `pipe_broken`, `deadline`, …; no catch-all). Each
  variant has a code, one line on what it means and one on what to do; the diagnostic
  text prints them under each failed step and after the log tail, for the codes that
  appear there.
- *Events*: `process_start` (mode, version, OS, arch), `startup_step` (lexicon, llama
  library, model, graph, English, rescorer: ok / skipped / failed with cause, ms), `ready`,
  `config_reload`, `request_failed` (op, cause), `store_write_failed` (store, io kind),
  `slow_conversion` (route, reading length, candidate count, ms, AI outcome; only above a
  threshold, since `stats.json` already counts the rest), `ipc` (Windows pipe client
  connect / disconnect / error), `panic` (file, line), `process_exit` (code). The existing
  `eprintln!` calls in the resident modes are replaced by these. In the resident modes the
  panic hook replaces the default hook (no message to stderr), and an error that ends the
  process prints its cause code only.
- *Self-test*: `kaeru-ime self-test <the launcher's engine args>` checks each step on its
  own (kanji lexicon, vocab lexicon, llama library, model, graph, English), so one missing
  asset does not hide another; when all load, it converts a fixed built-in reading once.
  It prints one JSON report line (version, OS, each step with outcome and ms), prints each
  failed step's error text to stderr (a refused `libllama` names itself only in the
  `dlopen` message), and exits 0 / 1; a watchdog thread ends it at its own limit. Each
  launcher parses `--self-test` (`-SelfTest`) first; in that mode it never runs
  `download-model.sh` (a missing model is passed on and fails the `model` step), and it
  runs the self-test in place of the resident mode, before anything that stops or starts
  a server. The Windows branch catches errors and writes each as one line. Each launcher
  and `KaeruIME` carry the marker string `kaeru-self-test-v1`. `KaeruIME --self-test`
  prints its version and exits before `IMKServer` starts.
- *Settings*: an async `run_self_test` command finds the launcher the OS runs (Linux: the
  `<exec>` of `/usr/share/ibus/component/kaeru-ime.xml`; macOS: the installed
  `KaeruIME.app`; Windows: `C:\ProgramData\KaeruIME\start-kaeru-server.ps1`), refuses one
  without the self-test marker (`launcher_without_self_test`), and runs the probes in
  turn with a deadline, draining stdout and stderr into 64 KiB ring buffers. While a run
  holds the claim, the restart command refuses with `self_test_running` (the button is
  also disabled). A `diagnostic_text` builder assembles:
  versions, OS (name, version, arch), the settings allowlist, the self-test report (exit
  status, stderr tail), and the last 50 log lines that match the log's line grammar
  (others dropped and counted), as Markdown in one fenced block, with the home directory
  as `~` and the user name as `<user>` (case-insensitive, `\`, `/` and JSON-escaped; the
  user name only as a whole token, bounded by a separator, start, end or a
  non-alphanumeric character, so a short login does not corrupt step names). The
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
  message or panic message reaches a log file or the diagnostic text. The one error text
  the diagnostic text holds is the self-test's own stderr: fixed reading, no history,
  paths redacted.
- The self-test never stops, restarts or connects to the resident IME.
- Nothing is sent over the network, and the self-test downloads nothing.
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
  `platforms/windows/scripts/start-kaeru-server.ps1` (`--self-test` / `-SelfTest`, no
  download in that mode, marker), `platforms/macos/KaeruIME/main.swift` (`--self-test`,
  marker).
- Unaffected by design, since logging needs an explicit `init`: `tests/protocol.rs`,
  `tests/chaos_and_live_conversion.rs`, the CLI batch modes.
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
   `diag_log::init` on a temp dir and `slow_conversion_ms: 0`, a session
   over `handle_stdio_command_json` types the canary `kanaria`, converts, picks a
   candidate, commits, sends surrounding text with the canary, and sends a malformed
   command with the canary in a wrong-typed field. The log dir has at least one
   `slow_conversion` and one `request_failed` line, and no line holds `kanaria`,
   `かなりあ`, `カナリア` or any returned candidate. Fails on main: no log file exists.
2. `log_event_rejects_text` (doctests, `compile_fail`): a `LogEvent` field built from a
   `String`, and the private value type named from outside the module, both fail to
   compile. Fails on main: the module does not exist; each doctest is shown to bite by
   compiling once the field type is widened to `String` or the value type made public.
3. `old_logs_are_deleted_and_size_is_capped` (`src/diag_log.rs`): a file dated 8 days
   back is deleted at `init`, one dated 6 days back is kept; a write on a new date deletes
   a file that has since passed 7 days; writes past the cap leave one `log_capped` line.
   Fails on main: nothing deletes or caps.
4. `self_test_reports_each_failed_step` (`tests/diagnostics_privacy.rs`): `kaeru-ime
   self-test` with an empty temp dir as `--lexicon-dir`, a missing `--llama-dylib` and a
   missing `--model` exits 1; the report lists `kanji_lexicon`, `vocab_lexicon`,
   `llama_library` and `model` as failed, and stderr names the missing library. With a
   limit of 0 the report's last step is `deadline`. Fails on main: `self-test` is an
   unknown command.
5. `self_test_runner_reports_signal_timeout_output_and_busy` (settings crate lib): a probe
   that kills itself with `SIGABRT` (as dyld does) is reported with the signal and its
   stderr tail; a probe writing 1 MiB to stderr exits normally and keeps only the tail; a
   probe sleeping past the limit is `timed_out` and reaped; a probe file without the
   marker is not run; a second run during one returns `already_running`. Unix probes use
   `sh`; a `cfg(windows)` variant of the timeout case runs in `rust-windows`. Fails on
   main: no runner.
6. `diagnostic_text_has_every_section_and_no_user_text` (settings crate lib): with the
   canary in the user dictionary, a style rule, `history.json`, `suggestions.json`,
   `inline_prediction_excluded_apps`, and a hand-written log line, the text has the
   version, OS, settings, self-test and log sections, no canary, and no home path or
   user name; the redactor turns Linux, macOS and Windows paths (both separators, other
   case, JSON-escaped) into `~` and `<user>`, and a one-letter user name leaves step
   names and versions intact. Fails on main: no builder.
7. `windows_self_test_branch_precedes_stop_process` (`kaeru-ime` lib test, run by CI on
   all three OSes): `include_str!` of `start-kaeru-server.ps1`; the `SelfTest` branch
   exits before the first `Stop-Process` and before any download. Fails on main: no
   branch.
8. `unix_launcher_self_test_never_downloads` (`kaeru-ime` lib test, `cfg(unix)`): each
   Unix launcher, copied into a temp layout with a stub `kaeru-ime` that prints its
   arguments, no model, and a stub `download-model.sh` that writes a marker file, is run
   with `--self-test` and `HOME`, `XDG_DATA_HOME` and `KAERU_MODEL` pointed into the temp
   dir (so a developer's own model cannot make it pass); the stub got `self-test` and the
   marker does not exist. Fails on
   main: the launcher runs the download and starts the resident mode.
9. `every_cause_explains_itself` (`src/diag_log.rs`, derived from the enum's own list
   via an exhaustive `ALL` array checked by a `match`): every `Cause` has a distinct code,
   a non-empty meaning and a non-empty action, and none is a catch-all (`error`,
   `unknown`, `other`). Fails on main: no `Cause` enum.

**Slices**:
1. **The daemon writes a private log** (tests 1–3, 9): `diag_log`, events in the resident
   modes, panic hook, retention, `eprintln!` calls replaced, `overview.md` *Data*.
   Independently useful: a developer can ask for the log file today.
2. **"診断情報をコピー" with a launch self-test** (tests 4–8), depends on 1: `self-test`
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
