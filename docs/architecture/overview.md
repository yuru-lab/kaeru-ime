# System Architecture

> **Status: as-built, for review.** Drafted from the committed code at `52138d026` as the initial baseline design. After the owner's review this becomes the living architecture doc; from then on, behaviour changes update this doc in the same PR.

Kaeru IME is a local-first Japanese and bilingual AI Input Method Editor built around a single OS-agnostic Rust engine and stateful IME controller shared across Linux, macOS, and Windows. All inference, dictionary lookup, personal learning, and configuration storage execute locally without network telemetry ([src/main.rs#L18-L30](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/src/main.rs#L18-L30)).

```mermaid
flowchart LR
    subgraph OSFrontends["OS Frontends (thin UI / event adapters)"]
        LinuxIBus["Linux IBus C-FFI\n(src/ibus/linux_ffi.rs)"]
        MacIMK["macOS InputMethodKit\n(platforms/macos/KaeruIME)"]
        WinTSF["Windows TSF COM DLL\n(platforms/windows/kaeru-tsf)"]
    end

    subgraph Daemon["kaeru-ime Resident Process (src/)"]
        Transport["Transport\nIBus FFI / JSONL stdio / Named Pipe"]
        Controller["IbusBridge / ImeController\n(per-context FSM)"]
        Session["Session + Engine\n(segments, history, stats, config)"]
    end

    subgraph Core["kaeru-engine Crate (crates/kaeru-engine/)"]
        Pipeline["ConversionPipelineFsm & InputKeyFsm"]
        Lexicon["Mmap Lexicons & Graph\n(.klex / .kgraph / English TSV)"]
        Llama["LlamaRuntime\n(dlopen libllama)"]
    end

    subgraph Settings["Kaeru Settings App (apps/kaeru-settings/)"]
        Tauri["Tauri v2 UI + Rust backend"]
    end

    subgraph Storage["Local User Data Dir"]
        Files["config.json, history.json,\nsuggestions.json, stats.json"]
    end

    LinuxIBus --> Transport
    MacIMK -- "JSONL stdin/stdout" --> Transport
    WinTSF -- "Named Pipe (bg thread)" --> Transport
    Transport --> Controller --> Session --> Pipeline
    Pipeline --> Lexicon
    Pipeline --> Llama
    Session <--> Files
    Tauri <--> Files
```

## Parts

Each part owns one responsibility and avoids duplicating logic across operating systems:

| Part | Location | Responsibility | Fact it owns | Ref |
|---|---|---|---|---|
| Workspace & CLI daemon (`kaeru-ime`) | `Cargo.toml`, `src/main.rs` | Wires engine assets, validates CLI flags, and runs one of the resident modes (`ibus`, `ibus-stdio`, `tsf-server`) or batch/eval commands (`convert`, `jsonl`, `session-eval`, `bench`, `ibus-xml`). | Process entrypoint, CLI flag contract, and neural engine startup wiring. | [Cargo.toml#L1-L25](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/Cargo.toml#L1-L25), [src/main.rs#L138-L264](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/src/main.rs#L138-L264), [src/main.rs#L344-L475](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/src/main.rs#L344-L475) |
| Neural conversion & input FSM engine (`kaeru-engine`) | `crates/kaeru-engine/src/` | OS-agnostic conversion pipeline (`ConversionPipelineFsm`), key/preedit FSM (`InputKeyFsm`), candidate menu/pool FSMs, romaji/typo/rewriter/symbol/English helpers, mmap lexicon & knowledge-graph readers, and dynamic `llama.cpp` FFI. | Conversion routing, candidate layer ordering, romaji/preedit rules, and `llama.cpp` inference lifecycle. | [crates/kaeru-engine/src/lib.rs#L1-L55](https://github.com/yuru-lab/kaeru-ime/blob/43d9f7349c8399c5dd484e19937f04759ab05746/crates/kaeru-engine/src/lib.rs#L1-L55), [crates/kaeru-engine/src/conversion_fsm.rs#L1-L60](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/crates/kaeru-engine/src/conversion_fsm.rs#L1-L60), [crates/kaeru-engine/src/input_fsm.rs#L1-L25](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/crates/kaeru-engine/src/input_fsm.rs#L1-L25) |
| Conversion session & fallback engine | `src/interaction/`, `src/engine.rs` | Coordinates `kaeru-engine::ConversionEngine` with segment state, style rules, commit chains, retroactive correction, and a dictionary-backed fallback `Engine` with optional async reranking. | Active conversion session state, segment editing, and privacy/deadline guards for the fallback engine. | [src/interaction/mod.rs#L110-L143](https://github.com/yuru-lab/kaeru-ime/blob/43d9f7349c8399c5dd484e19937f04759ab05746/src/interaction/mod.rs#L110-L143), [src/engine.rs#L38-L50](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/src/engine.rs#L38-L50) |
| Multi-context IME controller | `src/ibus/controller.rs`, `src/ibus/prediction.rs`, `src/ibus/protocol.rs` | Maintains per-`context_id` IME state (`Idle`, `Composing`, `Converting`), [Japanese preedit scheduling](../models/japanese-preedit.md), direct-mode English completion, and OS-agnostic UI action views (`PreeditView`, lookup view). | Per-window input state and wire action schema shared by all three OS frontends. | [src/ibus/controller.rs#L1-L43](https://github.com/yuru-lab/kaeru-ime/blob/43d9f7349c8399c5dd484e19937f04759ab05746/src/ibus/controller.rs#L1-L43), [src/ibus/protocol.rs#L63-L130](https://github.com/yuru-lab/kaeru-ime/blob/43d9f7349c8399c5dd484e19937f04759ab05746/src/ibus/protocol.rs#L63-L130) |
| OS frontends & launchers | `src/ibus/linux_ffi.rs`, `platforms/macos/KaeruIME/`, `platforms/windows/kaeru-tsf/`, `src/tsf_server.rs` | Translates native OS key/focus/surrounding-text events into controller commands and renders returned preedit, ghost text, and candidate popups. | Native OS IME integration and process isolation per platform. | [src/ibus/linux_ffi.rs#L348-L425](https://github.com/yuru-lab/kaeru-ime/blob/43d9f7349c8399c5dd484e19937f04759ab05746/src/ibus/linux_ffi.rs#L348-L425), [platforms/macos/KaeruIME/KaeruBridge.swift#L18-L91](https://github.com/yuru-lab/kaeru-ime/blob/43d9f7349c8399c5dd484e19937f04759ab05746/platforms/macos/KaeruIME/KaeruBridge.swift#L18-L91), [platforms/windows/kaeru-tsf/Cargo.toml#L1-L43](https://github.com/yuru-lab/kaeru-ime/blob/43d9f7349c8399c5dd484e19937f04759ab05746/platforms/windows/kaeru-tsf/Cargo.toml#L1-L43), [src/tsf_server.rs#L194-L265](https://github.com/yuru-lab/kaeru-ime/blob/43d9f7349c8399c5dd484e19937f04759ab05746/src/tsf_server.rs#L194-L265) |
| Desktop settings app (`kaeru-settings`) | `apps/kaeru-settings/` | Tauri v2 desktop app (TypeScript/Vite frontend embedded via `custom-protocol`) for editing user config, user dictionaries, compound suggestions, learning history, local stats, and restarting the daemon. | Interactive configuration UI and settings-side file management commands. | [apps/kaeru-settings/src-tauri/Cargo.toml#L1-L23](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/apps/kaeru-settings/src-tauri/Cargo.toml#L1-L23), [apps/kaeru-settings/src-tauri/src/lib.rs#L525-L544](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/apps/kaeru-settings/src-tauri/src/lib.rs#L525-L544) |
| Offline asset builders & benchmarks | `tools/`, `benchmarks/kaeru_bench/` | Builds binary `.klex` lexicons and `.kgraph` knowledge graphs offline; runs and compares Kaeru-Bench v1.0 accuracy/latency reports. | Offline binary asset generation and benchmark evaluation harness. | [scripts/kaeru-bench#L1-L14](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/scripts/kaeru-bench#L1-L14) |

### Japanese preedit

The controller owns the input buffer. The [preedit state machine](../models/japanese-preedit.md) owns selection, the display prefix, and the current timer and job. The input thread can search shared dictionaries and a snapshot of the personal index while a worker runs the same conversion pipeline as Space. New edits cancel obsolete work and replace the queued request. Only a poll matching the current reservation may publish a result.

Live mode starts a full search on completed kana and holds back ambiguous displays briefly. Normal mode dispatches a prefill on the next timer turn. After prefill, the worker can pause generation for the remainder of an 80 ms window so edits can reuse the prompt KV. Space wakes the worker immediately. The normal popup retains its configured delay and merges completions separately. Space can take the complete conversion before either display updates. It waits for matching work up to the job deadline, or runs the full search synchronously if no usable result exists. Segmentation still runs on Space. After 60 seconds without input or worker activity, the worker releases both models and their KV caches. The dictionaries stay available while the next model request reloads the weights.

The reading cursor orders equal-cost paths by position and pending text before retaining 24 paths, so a hash iteration tie cannot randomly discard the completed reading.

## Boundaries

All three OS frontends converge onto the same `IbusBridge` controller and JSON action contract; only the transport differs by OS:

- **Linux (IBus in-process FFI)**: `platforms/linux/kaeru-ibus.sh` reads `config.json` to select the GGUF model, thread count, and GPU offload setting, then `exec`s `kaeru-ime ibus`. Inside `kaeru-ime`, `src/ibus/linux_ffi.rs` dynamically loads `libibus-1.0` and `libglib-2.0` via `dlopen` and invokes `IbusBridge` directly in-process ([platforms/linux/kaeru-ibus.sh#L1-L113](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/platforms/linux/kaeru-ibus.sh#L1-L113), [src/ibus/linux_ffi.rs#L348-L425](https://github.com/yuru-lab/kaeru-ime/blob/43d9f7349c8399c5dd484e19937f04759ab05746/src/ibus/linux_ffi.rs#L348-L425)).
- **macOS (IMK child process over JSONL stdio)**: `KaeruBridge.swift` spawns `platforms/macos/kaeru-macos-engine.sh`, which `exec`s `kaeru-ime ibus-stdio --user-config`. Tagged JSON commands (`StdioCommand`: `ime_key_event`, `key_event`, `poll`, `timer_failed`, `focus_in`, `focus_out`, `reset`, `set_content_type`, `set_surrounding_text`, `candidate_clicked`) cross stdin, and `KaeruAction` JSON lines cross stdout ([platforms/macos/KaeruIME/KaeruBridge.swift#L18-L91](https://github.com/yuru-lab/kaeru-ime/blob/43d9f7349c8399c5dd484e19937f04759ab05746/platforms/macos/KaeruIME/KaeruBridge.swift#L18-L91), [platforms/macos/kaeru-macos-engine.sh#L101-L109](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/platforms/macos/kaeru-macos-engine.sh#L101-L109), [src/ibus/stdio.rs#L12-L102](https://github.com/yuru-lab/kaeru-ime/blob/43d9f7349c8399c5dd484e19937f04759ab05746/src/ibus/stdio.rs#L12-L102)).
- **Windows (TSF COM DLL + resident Named Pipe server)**: `kaeru_tsf.dll` runs inside each host application and talks over a Windows Named Pipe (defined in `src/tsf_server.rs` and `platforms/windows/kaeru-tsf/src/pipe_client.rs`) to a single resident `kaeru-ime.exe tsf-server` process using the same `handle_stdio_command_json` wire format ([src/tsf_server.rs#L194-L265](https://github.com/yuru-lab/kaeru-ime/blob/43d9f7349c8399c5dd484e19937f04759ab05746/src/tsf_server.rs#L194-L265), [platforms/windows/kaeru-tsf/src/pipe_client.rs#L1-L45](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/platforms/windows/kaeru-tsf/src/pipe_client.rs#L1-L45)).
- **Engine to `llama.cpp` (dynamic `dlopen` FFI)**: `LlamaRuntime` loads `libllama.so` / `libllama.dylib` / `llama.dll` at runtime without compile-time linking or subprocess IPC. The FFI mirrors the `llama.h` of one llama.cpp tag, named in `crates/kaeru-engine/llama-cpp-tag`, including `llama_context_params`, which crosses by value; CI and the release workflow build llama.cpp from that same file ([crates/kaeru-engine/src/llama_ffi.rs#L1-L24](https://github.com/yuru-lab/kaeru-ime/blob/81e13597a72d9c0fd8ab8f49a8236738b25f752e/crates/kaeru-engine/src/llama_ffi.rs#L1-L24), [crates/kaeru-engine/src/llama_ffi.rs#L423-L433](https://github.com/yuru-lab/kaeru-ime/blob/81e13597a72d9c0fd8ab8f49a8236738b25f752e/crates/kaeru-engine/src/llama_ffi.rs#L423-L433)).
- **Settings UI to daemon (shared local files + optional restart)**: `apps/kaeru-settings` reads and writes the JSON files in the user config directory directly via Tauri invoke commands; the resident daemon hot-reloads `config.json` on mtime/size change via `UserConfigHandle::reload_if_changed`, and engine-level changes (model/threads/GPU) can trigger `restart_ibus_engine` ([src/config.rs#L737-L805](https://github.com/yuru-lab/kaeru-ime/blob/43d9f7349c8399c5dd484e19937f04759ab05746/src/config.rs#L737-L805), [apps/kaeru-settings/src-tauri/src/lib.rs#L480-L544](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/apps/kaeru-settings/src-tauri/src/lib.rs#L480-L544)).

## Data

User state lives as plain JSON files beside `config.json`, whose platform-specific root is resolved in `default_config_path()` (`KAERU_IME_CONFIG`, `%APPDATA%\kaeru-ime`, `~/Library/Application Support/kaeru-ime`, or `$XDG_CONFIG_HOME` / `~/.config/kaeru-ime`) ([src/config.rs#L524-L562](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/src/config.rs#L524-L562)). Read-only language assets are stored separately from source code and loaded at startup.

| Data | Location / resolver | Writer(s) | Reader(s) | Privacy & concurrency notes | Ref |
|---|---|---|---|---|---|
| User config | `default_config_path()` (`config.json`) | `kaeru-settings`, daemon default bootstrap | `kaeru-ime` (`UserConfigHandle`), launchers, `kaeru-settings` | Atomic temp-file-then-rename writes; hot-reloaded by mtime/size. | [src/config.rs#L524-L562](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/src/config.rs#L524-L562), [src/config.rs#L718-L779](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/src/config.rs#L718-L779) |
| Learning history & bigrams | `history_path_for()` (`history.json`) | `kaeru-ime` on non-private commits; `kaeru-settings` on delete/clear | `kaeru-ime`, `kaeru-settings` | Excludes password/PIN/private fields and secret-like strings via `is_secret_like_string()`. | [src/history.rs#L1-L90](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/src/history.rs#L1-L90), [src/interaction/mod.rs#L169-L194](https://github.com/yuru-lab/kaeru-ime/blob/43d9f7349c8399c5dd484e19937f04759ab05746/src/interaction/mod.rs#L169-L194) |
| Compound suggestions | `suggestions_path_for()` (`suggestions.json`) | `kaeru-ime`, `kaeru-settings` (approve/dismiss) | `kaeru-settings` (`load_pruned_suggestions`) | Pruned against active dictionaries and capped by `suggestion_limit`. | [src/config.rs#L564-L585](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/src/config.rs#L564-L585) |
| Local usage stats | `stats_path_for()` (`stats.json`) | `kaeru-ime`, `kaeru-settings` (reset) | `kaeru-settings` | Numeric counters and latencies only; zero typed text stored; atomic temp-file write. | [src/stats.rs#L1-L90](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/src/stats.rs#L1-L90) |
| Diagnostic log | `logs/kaeru-<UTC date>.log` beside the bridge config | `ibus`, `tsf-server`, `ibus-stdio --user-config` | Local troubleshooting | Closed event fields, daily size cap and automatic pruning. No typed text, keys or error messages. | [Lifecycle](../models/diagnostic-log.md), [privacy rule](../rules/diagnostic-privacy.md) |
| Binary lexicons & knowledge graph | `--lexicon-dir` (`vocab_trie.klex`, `kanji_readings.klex`, optional `knowledge.kgraph`, English TSVs) | Offline `tools/` scripts & release packaging | `kaeru-engine` (read-only mmap on Unix, heap buffer elsewhere) | Embedded `data/extra_dict.tsv` overlay compiled into `kaeru-engine`. | [crates/kaeru-engine/src/lexicon.rs#L1-L60](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/crates/kaeru-engine/src/lexicon.rs#L1-L60), [src/main.rs#L199-L250](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/src/main.rs#L199-L250) |
| Neural GGUF model weights | User data/models dir resolved by OS launcher or `--model` | `scripts/release/download-model.{sh,ps1}` (fetched from Hugging Face at install/setup) | `LlamaRuntime` (read-only) | Not committed to git or bundled in OS installers (CC-BY-SA 4.0 weights kept separate from BSD-3-Clause code). | [README.md#L167-L170](https://github.com/yuru-lab/kaeru-ime/blob/43d9f7349c8399c5dd484e19937f04759ab05746/README.md#L167-L170), [platforms/linux/kaeru-ibus.sh#L19-L82](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/platforms/linux/kaeru-ibus.sh#L19-L82) |

## Failure

- **Missing or invalid `libllama` / model / lexicon**: `LlamaRuntime::load` and `make_neural_engine` return explicit `Err(String)` values instead of panicking; running without `--model` starts `kaeru-ime` in dictionary-only mode (`make_neural_engine` returns `Ok(None)`) ([src/main.rs#L138-L143](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/src/main.rs#L138-L143), [crates/kaeru-engine/src/llama_ffi.rs#L423-L425](https://github.com/yuru-lab/kaeru-ime/blob/81e13597a72d9c0fd8ab8f49a8236738b25f752e/crates/kaeru-engine/src/llama_ffi.rs#L423-L425)). Optional assets (`knowledge.kgraph`, English TSVs) are skipped when absent ([src/main.rs#L241-L250](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/src/main.rs#L241-L250)).
- **`libllama` from another llama.cpp version**: `LlamaApi::load` refuses a library that lacks any required symbol or the layout marker `llama_set_ctx_state_src`, with an error naming the library path and the expected tag ([crates/kaeru-engine/src/llama_ffi.rs#L314-L333](https://github.com/yuru-lab/kaeru-ime/blob/81e13597a72d9c0fd8ab8f49a8236738b25f752e/crates/kaeru-engine/src/llama_ffi.rs#L314-L333)). A library that loads but crashes, fails decoding or returns meaningless logits is caught before users get it: `scripts/smoke-engine.py` starts the engine and requires the exact conversion `今日はいい天気` (the lexicon lattice alone also yields kanji), in CI (`engine-smoke`) and on each OS's packaged build in the release workflow ([scripts/smoke-engine.py#L1-L17](https://github.com/yuru-lab/kaeru-ime/blob/81e13597a72d9c0fd8ab8f49a8236738b25f752e/scripts/smoke-engine.py#L1-L17), [.github/workflows/ci.yml#L89-L134](https://github.com/yuru-lab/kaeru-ime/blob/81e13597a72d9c0fd8ab8f49a8236738b25f752e/.github/workflows/ci.yml#L89-L134)).
- **Slow or failing reranker**: In `src/engine.rs`, async reranking is bounded by `budget`; exceeding the budget or returning an error falls back to base dictionary candidates (`deadline_fallback` / `model_error_fallback`) without blocking commits ([src/engine.rs#L342-L375](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/src/engine.rs#L342-L375)).
- **Sensitive or private input**. Password and PIN input ends the active preedit. Private input disables automatic model work and learning. Explicit Space can still convert the current reading locally. See the [privacy transition](https://github.com/yuru-lab/kaeru-ime/blob/43d9f7349c8399c5dd484e19937f04759ab05746/src/ibus/controller.rs#L1692-L1729) and [automatic request conditions](https://github.com/yuru-lab/kaeru-ime/blob/43d9f7349c8399c5dd484e19937f04759ab05746/src/ibus/controller.rs#L677-L773).
- **Stopped or stalled Windows `tsf-server`**: `kaeru_tsf.dll` isolates all pipe syscalls onto a background worker thread with `OVERLAPPED` I/O cancellation, explicit UI wait timeouts, and a reconnect cooldown so a dead or slow server never freezes host applications ([platforms/windows/kaeru-tsf/src/pipe_client.rs#L10-L46](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/platforms/windows/kaeru-tsf/src/pipe_client.rs#L10-L46)). Composition lock deferral (`TF_E_SYNCHRONOUS`), poll reconciliation, strict wire-envelope validation, and local `Enter`/`Escape` commit recovery are modelled in [docs/models/windows-tsf-composition.md](../models/windows-tsf-composition.md).
- **Malformed CLI/stdin requests or half-written config**: `validate_request()` rejects oversized readings/context and control characters; `validate_options()` rejects typed context on CLI argv (forcing stdin); `write_config()` writes to a PID-scoped temp file before atomic rename, and `reload_if_changed()` keeps the prior valid `UserConfig` on read/parse errors ([src/lib.rs#L120-L135](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/src/lib.rs#L120-L135), [src/main.rs#L72-L87](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/src/main.rs#L72-L87), [src/config.rs#L737-L805](https://github.com/yuru-lab/kaeru-ime/blob/43d9f7349c8399c5dd484e19937f04759ab05746/src/config.rs#L737-L805)).

Normal suggestions keep the first conversion. For two to four kana the first
distinct completion precedes neural continuations, then alternate conversions
take priority over the remaining completions. For longer readings the list
prioritizes continuations and up to two prefix completions before another conversion.
This ordering affects the popup only. Space retains the full conversion order.

The configured inference thread count is an upper bound. Both batch and single
token decoding respect the available CPU count. On a three-CPU system, two
workers leave a CPU for input and system activity. The conversion deadline applies
unchanged on all systems.

The [release verification model](../models/release-quality.md) describes the additional
checks on installed packages, neural inference and conversion quality. Each platform
must pass before the workflow can publish the tested revision.

## Why this shape

| # | Ground | Kind | Ref | Overturned if |
|---|---|---|---|---|
| G1 | Windows 11 packaged shell apps (`SearchHost.exe` / `StartMenuExperienceHost.exe`) can trigger re-entrant TSF callbacks inside `CreateFileW` on the UI thread, deadlocking the Start Menu/Search window; therefore `kaeru_tsf.dll` runs as an out-of-process client over a Named Pipe with all pipe I/O isolated on a background thread with bounded waits. | platform limit | [platforms/windows/kaeru-tsf/src/pipe_client.rs#L4-L20](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/platforms/windows/kaeru-tsf/src/pipe_client.rs#L4-L20) | Windows TSF guarantees non-reentrant file/pipe I/O on the UI thread across all packaged shell hosts. |
| G2 | One process shares the model and dictionaries across isolated input contexts. The model can be unloaded while idle. See the [memory measurements](../BENCHMARKS.md#shared-conversion). | measurement | [src/tsf_server.rs#L3-L7](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/src/tsf_server.rs#L3-L7) | Model + lexicon memory footprint shrinks enough that loading per host application is negligible. |
| G3 | Sharing `InputKeyFsm`, `ConversionPipelineFsm`, and `IbusBridge` across Linux, macOS, and Windows keeps romaji provenance, keybindings, candidate layers, and state transitions identical while keeping each OS frontend to a thin event/rendering adapter. | rule | [crates/kaeru-engine/src/input_fsm.rs#L1-L6](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/crates/kaeru-engine/src/input_fsm.rs#L1-L6), [src/ibus/controller.rs#L1-L23](https://github.com/yuru-lab/kaeru-ime/blob/43d9f7349c8399c5dd484e19937f04759ab05746/src/ibus/controller.rs#L1-L23) | One OS requires fundamentally incompatible input composition semantics that cannot be expressed in `ImeKey` / `PreeditView`. |
| G4 | Dynamic `dlopen` FFI to `llama.cpp` avoids subprocess IPC overhead and enables persistent KV-cache prefix reuse, batched multi-beam stepping, and direct top-K logit access inside `kaeru-engine`, while keeping `llama.cpp` replaceable per platform/GPU backend. | platform limit | [crates/kaeru-engine/src/llama_ffi.rs#L1-L5](https://github.com/yuru-lab/kaeru-ime/blob/81e13597a72d9c0fd8ab8f49a8236738b25f752e/crates/kaeru-engine/src/llama_ffi.rs#L1-L5) | A pure-Rust inference backend matches `llama.cpp` CPU/Metal/CUDA latency and GGUF quantization support without FFI. |
| G5 | AI model weights (`CC-BY-SA 4.0`) are downloaded separately at install time rather than committed to the repository or bundled into installers, preserving the BSD-3-Clause source license and keeping repository/installer artifacts small. | rule | [README.md#L167-L170](https://github.com/yuru-lab/kaeru-ime/blob/43d9f7349c8399c5dd484e19937f04759ab05746/README.md#L167-L170) | Model weights are relicensed permissively and installers are permitted to bundle tens of MiB of weights offline. |
| G6 | Embedding `apps/kaeru-settings/dist/` via Tauri's default `custom-protocol` feature ensures the `kaeru-settings` binary works standalone without a running Vite dev server. | requirement | [apps/kaeru-settings/src-tauri/src/lib.rs#L553-L570](https://github.com/yuru-lab/kaeru-ime/blob/52138d026a9e1195c0f25fa8db498ca1c91fd877/apps/kaeru-settings/src-tauri/src/lib.rs#L553-L570) | Settings UI is delivered through a host-provided web runtime instead of a standalone binary. |
| G7 | A `libllama` whose structs differ from the FFI corrupts memory instead of failing: the v1.2.0 library with the FFI's earlier (v0.9.0) `llama_context_params` crashed the engine with SIGSEGV at startup. v0.1.1 shipped llama.cpp b5092, which lacks `llama_get_memory`, because the release checks only ran `--help`. | measurement | [issue #21](https://github.com/yuru-lab/kaeru-ime/issues/21), [crates/kaeru-engine/src/llama_ffi.rs#L16-L24](https://github.com/yuru-lab/kaeru-ime/blob/43d9f7349c8399c5dd484e19937f04759ab05746/crates/kaeru-engine/src/llama_ffi.rs#L16-L24) | llama.cpp guarantees a stable C ABI across versions, or the FFI stops passing llama.cpp structs by value. |

**Ruled out**
- Loading the neural model in-process inside `kaeru_tsf.dll`: G1, G2.
- Calling `CreateFileW` / synchronous pipe I/O on the Windows TSF UI thread: G1.
- Spawning a `llama-cli` subprocess per conversion instead of `dlopen` FFI: G4.
- Re-implementing romaji/conversion FSM logic independently in Swift, Linux IBus, and Windows TSF: G3.
- Bundling CC-BY-SA 4.0 model weights in git or release installers: G5.
- Loading whichever `libllama` is installed without checking it matches the pinned tag, or releasing without running a conversion: G7.
