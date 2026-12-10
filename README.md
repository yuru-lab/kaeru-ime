# Kaeru IME

**Local-first, Mozc-free Japanese / Bilingual AI IME written in Pure Rust** — running natively on **Linux (IBus)** and **Windows 11 (TSF)** with a single shared Finite State Machine (FSM) core and custom 3-tier Kaeru neural models.

- **100% Local & Private**: Zero cloud calls, zero telemetry; neural conversion, context disambiguation, typo recovery, bilingual English assistance, and personal learning run entirely on-device (~140–210 MiB RSS).
- **Zero Mozc / Zero ONNX**: Powered by `kaeru-engine` (Pure Rust FSM pipeline + zero-copy mmap SudachiDict `.klex` + Micro-GraphRAG `.kgraph` + Hybrid `<BOTAG>en` × `EnglishAssist` + `llama.cpp` FFI).
- **Custom 3-Tier Frog Models (100% Pure K-Quant)**: Choose between **トノサマガエル** (Flagship 89M), **アマガエル** (Fast Mid 48M), and **オタマジャクシ** (Ultra-Light 29M) directly from the Settings dropdown.

---

## Model Lineup — Kaeru Models v1 (Choose Your Frog 🐸)

All v1 models are published on Hugging Face ([`Yurup/kaeru-models`](https://huggingface.co/Yurup/kaeru-models), CC-BY-SA 4.0) and evaluated on CPU (4 threads, `cursor-beam` v2 + Hybrid English) across **1,000 test cases** (740 existing + 260 strictly unseen holdout). See [docs/BENCHMARKS.md](docs/BENCHMARKS.md) for pre-quantization BF16 baselines, pure `raw-greedy` vs `cursor-beam` latency/accuracy tables, and full comparisons against `sweet-zenz` and `zenz`.

| Model (v1) | Japanese Name | Smartness | Params | GGUF Size | AJIMEE Top-1 | MinCER ↓ | `sweet_plus` 9cat | p50 Latency | **Unseen 260** | Best For |
| :--- | :--- | :---: |---:|---:|---:|---:|---:|---:|---:| :--- |
| **`kaeru-tonosama`** *(Default)* | **トノサマガエル** | ★★★ | 88.9M | **60.8 MiB** (`Q5_K_M`) | **88.0%** | **1.45%** | **94.3 / 90.0%** | 57.1ms *(raw 41.1ms)* | **80.4%** *(JP 90%)* | Flagship accuracy (long sentences, context, bilingual) |
| **`kaeru-amagaeru`** | **アマガエル** | ★★☆ | 47.6M | **28.3 MiB** (`Q4_K_M`) | **83.5%** | **2.02%** | **92.3 / 87.0%** | **26.0ms** *(raw 16.8ms)* | **80.0%** *(JP 87%)* | Balanced & 2.2× faster everyday typing |
| **`kaeru-otama`** | **オタマジャクシ** | ★☆☆ | 29.4M | **17.9–20.5 MiB** (`Q4/Q5`) | **79.0–80.0%** | **2.83%** | **90.7 / 85.0%** | **20.6ms** *(raw 12.7ms)* | **78.8%** *(JP 85%)* | Ultra-lightweight laptops & minimal RAM |

> Switch models anytime in **Kaeru IME 設定 → 変換・AI → 変換 AI モデル** (or via `KAERU_MODEL=/path/to/model.gguf`).

---

## Quick Commands (Start Here)

Use the unified root entrypoint (`./kaeru.sh` on Linux, `.\kaeru.ps1` on Windows):

```powershell
# Windows (PowerShell): build -> create GUI installer -> run (zero reboot)
.\kaeru.ps1 installer -Run

# Or hot-swap directly into C:\ProgramData\KaeruIME (Administrator PowerShell):
.\kaeru.ps1 install
```

```bash
# Linux (bash): build -> install IBus + Settings app
./kaeru.sh install

# Linux: build .deb & .tar.gz release packages into dist/
./kaeru.sh package
```

## Installer & Artifact Locations

| Purpose | File / Path |
| :--- | :--- |
| **Unified CLI (Windows / Linux)** | [`kaeru.ps1`](kaeru.ps1) / [`kaeru.sh`](kaeru.sh) |
| **Windows Setup EXE (built output)** | `dist/KaeruIME-Setup-0.1.0-x64.exe` |
| **Windows Installer Source (Inno Setup)** | [`platforms/windows/installer/kaeru-ime.iss`](platforms/windows/installer/kaeru-ime.iss) & [`scripts/release/build-windows-installer.ps1`](scripts/release/build-windows-installer.ps1) |
| **Windows Installed Runtime** | `C:\ProgramData\KaeruIME\` (`kaeru_tsf.dll`, `kaeru-ime.exe`, `kaeru-settings.exe`) + `%LOCALAPPDATA%\KaeruIME\` |
| **Linux `.deb` / `.tar.gz` (built output)** | `dist/kaeru-ime_0.1.0_amd64.deb` / `dist/kaeru-ime-linux-x64.tar.gz` |
| **Linux Installer / Packager Source** | [`platforms/linux/install-ibus.sh`](platforms/linux/install-ibus.sh) / [`scripts/release/build-linux-deb.sh`](scripts/release/build-linux-deb.sh) |
| **Linux Installed Runtime** | `~/.local/share/kaeru-ime/` (source install) or `/usr/share/kaeru-ime/` (`.deb`) |

---

## Architecture

```text
kaeru-ime/
├── kaeru.sh / kaeru.ps1        # Unified build / install / installer / test entrypoints
├── crates/kaeru-engine/        # OS-agnostic Pure Rust core FSMs, mmap lexicons, GraphRAG, Hybrid EnglishAssist, llama FFI
├── src/                        # Resident IME bridge (`ibus`, `ibus-stdio`, `tsf-server`), config, history, stats
├── platforms/
│   ├── linux/                  # Native Linux IBus launcher & GNOME install/uninstall scripts
│   └── windows/
│       ├── kaeru-tsf/          # Native Windows 11 TSF COM DLL (`kaeru_tsf.dll`, Win+Space, AppContainer-safe)
│       ├── installer/          # Inno Setup (`kaeru-ime.iss`) & post-install/pre-uninstall hooks
│       └── scripts/            # PowerShell install / uninstall / Named Pipe server startup scripts
├── apps/kaeru-settings/        # Cross-platform desktop Settings UI (Tauri 2 + TypeScript)
├── data/                       # BSD-3-Clause runtime tables (`symbols.tsv`, `itaiji_variants.tsv`, `extra_dict.tsv`)
├── tools/                      # Offline builders (`build_lexicon.py`, `build_knowledge_graph.py`)
├── benchmarks/                 # 6 frozen evaluation suites (1,000 cases incl. 260 unseen holdout)
├── training/                   # Reproducible custom model pretrain / KD / DPO / WiSE-FT / GGUF export pipeline
├── docs/                       # Benchmark reports (`BENCHMARKS.md`)
├── scripts/release/            # Release packagers (Linux / Windows / Lexicon) & model downloader
├── licenses/                   # Full upstream LICENSE & LEGAL texts bundled into release archives
└── tests/                      # Rust integration tests + live IBus E2E suite
```

---

## Key Features

- **Context-Aware Conversion**: Reads surrounding text (`left_context`) on both Linux (IBus) and Windows (TSF `ITfContext`) to disambiguate homophones via neural scoring + Micro-GraphRAG (`ご飯を食べるときに` + `はし` → `箸`, `川の` + `はし` → `橋`).
- **Hybrid Bilingual English Assistance**: Combines Kaeru's native `<BOTAG>en` neural pass with a `<0.2ms` Pure-Rust SymSpell + 30k real-human-typo + 220k bigram engine (**100%** on `en_spell`, **92%** on unseen 1–4-word typos, **100%** clean-English guard).
- **Strict Rank-2+ Typo Guard**: Recovers accidental Japanese typos via confidence-gated `<BOTAG>TYPO` neural repair while guaranteeing Rank #1 always respects exact readings (`CandidatePool`).
- **Inline Prediction & Zero-Query Bigrams**: Tab-completes phrases inline (`chip` or `ghost` mode), learns personal bigrams locally, and auto-detects temporary ASCII input seamlessly.
- **Standard Japanese IME Keybindings**: JIS X 4063 / Mozc-compatible romaji (`nn` / `xn` / `n'` → `ん`), `Space` conversion, `Shift+Left/Right` bunsetsu resizing, `Ctrl+U/I/O/P/T` & `F6–F10` kana/width transforms, `Alt+Z` / `Ctrl+Shift+R` retroactive context fix.
- **Native Settings App**: Switch AI models (トノサマガエル / アマガエル / オタマジャクシ), toggle live conversion & GPU offload, manage user dictionaries (TSV/CSV), proofreading profiles, and local stats via `kaeru-settings`.

---

## Quick Start (Build from Source)

### 1. Build from Source

```bash
# Build Settings UI frontend + Rust workspace
(cd apps/kaeru-settings && npm ci && npm run build)
cargo build --release --workspace
```

On Windows, also build the native TSF COM DLL:

```powershell
cargo build --release --manifest-path platforms\windows\kaeru-tsf\Cargo.toml
```

### 2. Download a Model (CC-BY-SA 4.0)

```bash
# Linux / macOS — choose tonosama (default), amagaeru, otama, or zenz
./scripts/release/download-model.sh tonosama
```

```powershell
# Windows — choose tonosama (default), amagaeru, otama, or zenz
.\scripts\release\download-model.ps1 -Tier tonosama
```

### 3. Install & Run

**Linux (IBus / GNOME):**
```bash
./platforms/linux/install-ibus.sh
./platforms/linux/install-settings-app.sh
```

**Windows 11 (TSF — run `install-tsf.ps1` in an elevated PowerShell):**
```powershell
.\platforms\windows\scripts\install-tsf.ps1
.\platforms\windows\scripts\start-kaeru-server.ps1
# Press Win+Space and select "Kaeru IME"
```

---

## Building Release Archives

All release packages produced by `scripts/release/` contain **only permissive-licensed files** (BSD-3-Clause / Apache-2.0 / MIT / ODC-By 1.0) with full upstream `licenses/` notices bundled:

```bash
# OS-independent lexicon & Micro-GraphRAG pack (dist/kaeru-lexicon-v2.tar.gz & .zip)
./scripts/release/package-lexicon.sh

# Linux x64 release archive (dist/kaeru-ime-linux-x64.tar.gz)
./scripts/release/package-linux.sh
```

```powershell
# Windows x64 release archive (dist\kaeru-ime-windows-x64.zip)
.\scripts\release\package-windows.ps1
```

---

## Licensing

- **Kaeru IME Source Code & `data/*.tsv`**: [BSD-3-Clause](LICENSE).
- **Lexicon Pack (`kaeru-lexicon-v2`)**: Permissive — Apache-2.0 + SudachiDict `LEGAL` (UniDic BSD-3-Clause, NEologd attributions), ODC-By 1.0 (FineWeb-2), and MIT (SymSpell).
- **Inference Runtime (`llama.cpp`)**: MIT.
- **Neural Models (`kaeru-tonosama` / `kaeru-amagaeru` / `kaeru-otama` & upstream `zenz-v3.2-small`)**: **CC-BY-SA 4.0** — NOT redistributed in this repository or in release archives; downloaded separately from Hugging Face.

See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) and [`licenses/`](licenses/) for full attribution and license texts.
