# Diagnostic privacy

Nothing the person typed reaches the log file or the copied diagnostic text: not the
reading, the preedit, candidates, committed text, surrounding text, keys, user dictionary
entries, style rules, history, or any error or panic message. The log holds codes, counts,
lengths and durations. What the log records and why is in
[requirements/diagnostics.md](../requirements/diagnostics.md).

## What must hold

- **The logger takes no text.** A log event is a variant of one closed enum in
  `src/diag_log.rs`. Every field is a number, a duration, a bool, or a fieldless enum
  written as its `&'static str` code. The value type the writer formats has no variant
  that holds a runtime string, so a `String`, `&str` or `char` cannot be passed in without
  a compile error.
- **Errors are logged as codes, never as their message.** Many errors in this codebase are
  `String`s, and some of them carry the input that caused them (G1). An error becomes a
  log field only through an enum of causes (`file_missing`, `io:<kind>`,
  `invalid_command`, …).
- **Panics are logged as source file and line only**, never their message (G2).
- **The diagnostic text has only fixed sources**: versions, OS facts, an allowlist of
  non-text settings (`active_model` and the on/off switches of `UserConfig`; never
  `inline_prediction_excluded_apps`), the self-test report, and the log tail. It never
  reads `history.json`, `suggestions.json`, the user dictionary or style rules.
- **The self-test converts a fixed reading** built into `kaeru-ime`, loads no user config
  beyond what the launcher reads for model and threads, and loads no history; its stderr
  therefore holds no typed text. The settings app removes `KAERU_TRACE` from its
  environment.
- **The home directory is shown as `~`** in the diagnostic text (the self-test's stderr
  can carry paths).
- **stderr is not the log.** Existing `eprintln!` calls in the resident modes are replaced
  by log events. `KAERU_TRACE` (`crates/kaeru-engine/src/conversion_fsm.rs`) stays a
  developer switch for CLI runs; it prints the top candidate and never writes to the log.

## Why

A person pastes the diagnostic text into a public issue. Anything typed into an IME can
be a password, a private message or a name, and the IME sees all of it. A filter that
removes text after the fact misses the next new field; a logger that cannot be given text
does not.

## What checks it

- A `compile_fail` doctest in `src/diag_log.rs`: building a log event from a `String`
  fails to compile.
- The canary test (`tests/diagnostics_privacy.rs`): a scripted session over
  `handle_stdio_command_json` types, converts, commits, sends surrounding text and
  malformed commands carrying a canary, with the slow-conversion threshold at zero so
  conversion events are written; the log is not empty, and no form of the canary
  (romaji, hiragana, katakana, any candidate returned) is in it.
- The diagnostic-text test in `apps/kaeru-settings/src-tauri`: with the canary in the user
  dictionary, history and log, the copied text contains every section and neither the
  canary nor the home path.
- Review: a new log event or diagnostic section is checked against this rule.

## Why this shape

| # | Ground | Kind | Ref | Overturned if |
|---|---|---|---|---|
| G1 | A malformed command's error message echoes the value that was sent: `printf '%s\n' '{"type":"candidate_clicked","context_id":"c1","index":"かえるカナリア"}' \| kaeru-ime ibus-stdio --demo-rules` prints `invalid ibus-stdio command: invalid type: string "かえるカナリア", expected usize`. | measurement | [src/ibus/stdio.rs#L108](https://github.com/yuru-lab/kaeru-ime/blob/d6e9d92976d1468638da627756a18e9300742b5b/src/ibus/stdio.rs#L108) (run on d6e9d92, 2026-12-16 JST) | errors stop carrying their input (serde_json and every own error) |
| G2 | A panic on a string slice prints the character it hit: slicing `かえるカナリア` at byte 1 panics with `it is inside 'か' (bytes 0..3 of string)`. | measurement | `rustc 1.99.1`, a one-line program `&s[0..1]` run with that argument | the standard library stops quoting the string in panic messages |
| G3 | The owner asked that input text, candidates and keys are never recorded, by type, and that a test proves it for the log and the diagnostic text. | owner's preference | [issue #9](https://github.com/yuru-lab/kaeru-ime/issues/9) | the owner changes the request |
| G4 | The Linux key-event error path already prints an error `String` to stderr, which `ibus-daemon` passes on to wherever its own stderr goes. | measurement | [src/ibus/linux_ffi.rs#L542-L545](https://github.com/yuru-lab/kaeru-ime/blob/d6e9d92976d1468638da627756a18e9300742b5b/src/ibus/linux_ffi.rs#L542-L545) | that path is removed |
| G5 | `KAERU_TRACE` prints the top candidate to stderr. | measurement | [conversion_fsm.rs#L174-L180](https://github.com/yuru-lab/kaeru-ime/blob/d6e9d92976d1468638da627756a18e9300742b5b/crates/kaeru-engine/src/conversion_fsm.rs#L174-L180) | the trace stops printing candidates |

**Ruled out**
- Redacting text from log lines before writing: G1, G2 (the leaks come from messages
  nobody wrote as a field; a filter would have to know every such message).
- Logging error messages "only on error": G1 (the error is exactly where input is echoed).
