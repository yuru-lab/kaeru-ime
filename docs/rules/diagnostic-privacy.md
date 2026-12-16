# Diagnostic privacy

Nothing the person typed reaches the log file or the copied diagnostic text: not the
reading, the preedit, candidates, committed text, surrounding text, keys, user dictionary
entries, style rules, history, or any error or panic message. The log holds codes, counts,
lengths and durations. What the log records and why is in
[requirements/diagnostics.md](../requirements/diagnostics.md).

## What must hold

- **The logger takes no text.** The only public way to write is `diag_log::log(LogEvent)`.
  `LogEvent` is one closed enum in `src/diag_log.rs`; its fields are numbers, durations,
  bools, and the module's own fieldless enums (causes, steps, routes, …). The value type
  the writer formats, which turns those enums into `&'static str` codes, and the writer
  itself are private to the module. So a `String`, `&str`, `char` or a leaked
  `&'static str` cannot be passed in from outside without a compile error.
- **Numbers are limited by the closed event list, not by type.** A number could carry a
  key code or a character; the event list allows only counts, lengths, durations, exit
  codes, line numbers and process ids, and review keeps it that way. Lengths are of the
  reading and the candidate list, never of a single key.
- **Errors are logged as codes, never as their message.** Many errors in this codebase are
  `String`s, and some of them carry the input that caused them (G1). An error becomes a
  log field only through an enum of causes (`file_missing`, `io:<kind>`,
  `invalid_command`, …).
- **Panics are logged as source file and line only**, never their message (G2). In the
  resident modes the panic hook replaces the default hook, so the message is not printed
  to stderr either; on macOS that stderr goes to the unified log
  ([KaeruBridge.swift#L209-L219](https://github.com/yuru-lab/kaeru-ime/blob/d6e9d92976d1468638da627756a18e9300742b5b/platforms/macos/KaeruIME/KaeruBridge.swift#L209-L219)).
  For the same reason, a resident mode that ends with an error prints only its cause code,
  not `Error: {error}` ([src/main.rs#L479](https://github.com/yuru-lab/kaeru-ime/blob/d6e9d92976d1468638da627756a18e9300742b5b/src/main.rs#L479)).
- **The diagnostic text has only fixed sources**: versions, OS facts, an allowlist of
  non-text settings (`active_model` and the on/off switches of `UserConfig`; never
  `inline_prediction_excluded_apps`), the self-test report, and the log tail. It never
  reads `history.json`, `suggestions.json`, the user dictionary or style rules. Each log
  line is checked against the log's line grammar before it is copied, and a line that does
  not match (a hand-edited or corrupt file) is dropped and counted.
- **The self-test converts a fixed reading** built into `kaeru-ime`, loads no user config
  beyond what the launcher reads for model and threads, and loads no history; its stderr
  therefore holds no typed text, and it prints the error text of a failed step there (a
  refused `libllama` names itself only in the `dlopen` message). The settings app removes
  `KAERU_TRACE` from its environment.
- **No home path or user name in the diagnostic text.** The self-test's stderr can carry
  paths (`C:\Users\<name>\…`, `/home/<name>/…`). Before copying, the home directory is
  replaced by `~` and the user name by `<user>`, case-insensitively, with `\`, `/` and
  JSON-escaped (`\\`) separators; the user name only as a whole token, so a short login
  does not corrupt the rest of the text. The Windows launcher's self-test branch writes each
  error as one line, so no path is split across a wrap.
- **stderr is not the log.** Existing `eprintln!` calls in the resident modes are replaced
  by log events. `KAERU_TRACE` (`crates/kaeru-engine/src/conversion_fsm.rs`) stays a
  developer switch for CLI runs; it prints the top candidate and never writes to the log.

## Why

A person pastes the diagnostic text into a public issue. Anything typed into an IME can
be a password, a private message or a name, and the IME sees all of it. A filter that
removes text after the fact misses the next new field; a logger that cannot be given text
does not.

## What checks it

- `compile_fail` doctests in `src/diag_log.rs`: building a `LogEvent` field from a
  `String`, and reaching the private value type from outside the module, both fail to
  compile.
- The canary test (`tests/diagnostics_privacy.rs`): a scripted session over
  `handle_stdio_command_json` types, converts, commits, sends surrounding text and
  malformed commands carrying a canary, with the slow-conversion threshold at zero so
  conversion events are written; the log is not empty, and no form of the canary
  (romaji, hiragana, katakana, any candidate returned) is in it.
- The diagnostic-text test in `apps/kaeru-settings/src-tauri`: with the canary in the user
  dictionary, style rules, history, suggestions, `inline_prediction_excluded_apps` and a
  hand-written log line, the copied text contains every section and neither the canary
  nor the home path.
- The redactor's unit test: Linux, macOS and Windows paths (both separators, other case,
  JSON-escaped) come out as `~` and `<user>`.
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
