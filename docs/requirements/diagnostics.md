# Diagnostics

When Kaeru IME misbehaves, the person reporting it pastes one block of text into an issue,
and the person fixing it can see what happened without taking the release binaries apart.
Two things give that text: a local log written by the resident `kaeru-ime` process, and a
"copy diagnostics" button in Kaeru Settings that adds versions, the OS, a launch self-test
and the tail of the log. Neither ever holds what the person typed
([rules/diagnostic-privacy.md](../rules/diagnostic-privacy.md)).

## Who

- **The person filing an issue**: something does not type, is slow, or stopped working.
  They can open Kaeru Settings, but they cannot read stderr of an IME process, and they
  should not have to know where it goes on their OS.
- **The person fixing it**: needs the version, the OS, which startup step failed and how
  long things took, from the issue alone.

## Must be able to

1. The resident process (`ibus`, `ibus-stdio`, `tsf-server`) writes a log file on the
   local disk, on all three OSes, without any setup.
2. The log records only events of a closed list: process start and exit, each startup
   step with its outcome and duration, config reloads, failed requests and store writes,
   slow conversions, IPC connection changes, panics. Each with codes, counts, lengths and
   durations only.
3. A reader names the cause from one line, without the source: every failure line says
   which step or operation failed, a cause code specific enough to act on (`file_missing`,
   `not_a_model_file`, `library_refused`, `io:permission_denied`, … never a catch-all
   `error`), and the OS error kind where there is one.
4. The log never holds typed text, candidates, surrounding text, keys, dictionary or
   history entries, or panic and error message text.
5. Old log files are deleted automatically, also in a process that runs for weeks, and
   the log's total size stays bounded.
6. Kaeru Settings has a "診断情報をコピー" button that puts on the clipboard: the
   versions of `kaeru-settings` and `kaeru-ime`, the OS name, version and architecture,
   an allowlist of non-text settings, the result of a launch self-test, and the log tail.
   Each failed step and each cause code in it comes with one line on what it means and
   what to do (for example `model: file_missing` → the model was not downloaded; run
   `download-model`).
7. The self-test runs the launcher the OS itself runs, with the resident mode swapped for
   a one-shot check, so a binary or library the OS refuses to load (#4) shows up as a
   failed step with the loader's message. On macOS it also starts the IMK host binary.
8. The self-test never stops, restarts or talks to the running IME, and never downloads
   anything: a missing model is a failed step.
9. The copied text pastes into a GitHub issue as is: Markdown, inside one fenced block,
   with the home directory shown as `~`.
10. Nothing leaves the machine except by the person's own paste.

## Constraints

- Local-first: no network, no telemetry ([architecture/overview.md](../architecture/overview.md)).
- The log sits beside `config.json`, in `logs/`, so one resolver (`default_config_path()`
  in `src/config.rs`) serves the daemon, the settings app and tests (`KAERU_IME_CONFIG`).
- The Windows `tsf-server` runs with a hidden window and the Linux engine under
  `ibus-daemon`; neither has a stderr a person can read, so the log is a file.

## Acceptance

| # | Outcome | Checked by |
|---|---|---|
| 1, 2 | Startup and failures land in the log | integration test over `handle_stdio_command_json` with `diag_log::init` on a temp dir |
| 3, 6 | Every cause names itself and its remedy | test over the cause enum's own list: every variant has a distinct code and a non-empty meaning and action; no variant is a catch-all |
| 4 | No typed text in the log | canary test: a scripted session types, converts, commits, sends surrounding text and malformed commands that carry a canary; no form of it is in any log file |
| 4 | No text can be handed to the logger | a `compile_fail` doctest passing a `String` to a log event |
| 5 | Retention | unit test: files past the age limit are deleted at start and when a write opens a new day's file; a file at the size cap gets one `log_capped` line, then nothing |
| 6, 9 | Diagnostic text | test: canary in the user dictionary, style rules, history, suggestions, excluded apps and a hand-written log line; the text has every section, no canary and no home path |
| 7 | Self-test catches a refused launch | test: a self-test probe killed by a signal or exiting non-zero is reported with its exit status and stderr tail; on a Mac, the v0.1.0 bundle (#4) reports a failed step (owner, by hand) |
| 8 | Self-test leaves the IME alone and offline | cargo tests: the Windows launcher's self-test branch returns before its `Stop-Process`; each Unix launcher's self-test with no model never runs `download-model.sh` |

## Out of scope

- Sending logs anywhere, automatic or opt-in.
- Crash dumps.
- Logging from the OS frontends that run inside other processes (the Windows TSF DLL, the
  macOS IMK host); a refused launch of the IMK host is covered by the self-test.

## Why this shape

| # | Ground | Kind | Ref | Overturned if |
|---|---|---|---|---|
| G1 | #4 was diagnosed by taking the released binaries apart; the IME host never ran, so nothing inside it could have logged. | incident | [issue #4 comment](https://github.com/yuru-lab/kaeru-ime/issues/4#issuecomment-7758022504) | a refused launch leaves a record the person can paste without a self-test |
| G2 | Today the only output is `eprintln!` to stderr, which goes nowhere a person can read: Windows starts `tsf-server` hidden, Linux runs it under `ibus-daemon`, macOS forwards it to `NSLog`. | platform limit | [src/main.rs#L477-L482](https://github.com/yuru-lab/kaeru-ime/blob/d6e9d92976d1468638da627756a18e9300742b5b/src/main.rs#L477-L482), [start-kaeru-server.ps1#L114-L118](https://github.com/yuru-lab/kaeru-ime/blob/d6e9d92976d1468638da627756a18e9300742b5b/platforms/windows/scripts/start-kaeru-server.ps1#L114-L118), [KaeruBridge.swift#L209-L219](https://github.com/yuru-lab/kaeru-ime/blob/d6e9d92976d1468638da627756a18e9300742b5b/platforms/macos/KaeruIME/KaeruBridge.swift#L209-L219) | every OS frontend shows the engine's stderr to the person |
| G3 | The owner asked for a local file with automatic deletion, events limited to kind, length, duration and error, no typed text, and a "copy diagnostics" button with a launch test. | owner's preference | [issue #9](https://github.com/yuru-lab/kaeru-ime/issues/9) | the owner changes the request |
| G4 | The Windows launcher stops every `kaeru-ime` process before starting one, so a self-test that ran it unchanged would stop the IME. | platform limit | [start-kaeru-server.ps1#L94-L95](https://github.com/yuru-lab/kaeru-ime/blob/d6e9d92976d1468638da627756a18e9300742b5b/platforms/windows/scripts/start-kaeru-server.ps1#L94-L95) | the launcher no longer stops running servers |
| G5 | The launcher the OS runs is findable from the settings app: the IBus component's `<exec>` in `/usr/share/ibus/component/kaeru-ime.xml`, the IMK bundle, and the fixed Windows install path the settings app already uses. | platform limit | [install-ibus.sh#L149-L153](https://github.com/yuru-lab/kaeru-ime/blob/d6e9d92976d1468638da627756a18e9300742b5b/platforms/linux/install-ibus.sh#L149-L153), [build-linux-deb.sh#L63](https://github.com/yuru-lab/kaeru-ime/blob/d6e9d92976d1468638da627756a18e9300742b5b/scripts/release/build-linux-deb.sh#L63), [KaeruBridge.swift#L171-L186](https://github.com/yuru-lab/kaeru-ime/blob/d6e9d92976d1468638da627756a18e9300742b5b/platforms/macos/KaeruIME/KaeruBridge.swift#L171-L186), [lib.rs#L501](https://github.com/yuru-lab/kaeru-ime/blob/d6e9d92976d1468638da627756a18e9300742b5b/apps/kaeru-settings/src-tauri/src/lib.rs#L501) | a platform hides the registered launcher from the user's own processes |
| G6 | The owner asked that a reader of the log can find the cause at once ("ログは読んだ人が原因がすぐに特定できるように"); with messages excluded (rules/diagnostic-privacy.md), the cause codes carry that. | owner's preference | [PR #16 comment](https://github.com/yuru-lab/kaeru-ime/pull/16#issuecomment-7768939941) | the owner changes the request |

**Ruled out**
- The OS log facilities (journald, unified log, Event Log) as the store: G2 (each needs its
  own tool to read, and none is one paste).
- A self-test inside the settings process (running the engine in-process there): it would not see the
  launcher, the config the launcher reads, or a binary the OS refuses (G1, G5).
