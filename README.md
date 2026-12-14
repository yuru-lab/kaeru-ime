# Kaeru IME

**Local-first, Mozc-free Japanese / Bilingual AI IME written in Pure Rust** — running natively on **macOS (InputMethodKit)**, **Windows 11 (TSF)**, and **Linux (IBus)** with a single shared Finite State Machine (FSM) core and custom 3-tier **Kaeru Models** (`kaeru-large` / `kaeru-medium` / `kaeru-small`).

- **100% Local & Private**: Zero cloud calls, zero telemetry; neural conversion, bidirectional context disambiguation, typo recovery, bilingual English assistance, and personal learning run entirely on-device (~112–218 MiB RSS).
- **Zero Mozc / Zero ONNX**: Powered by `kaeru-engine` (Pure Rust FSM pipeline + zero-copy mmap SudachiDict `.klex` + Micro-GraphRAG `.kgraph` + Hybrid Neural × `EnglishAssist` + `llama.cpp` FFI).
- **Custom 3-Tier Bilingual Models (`Qwen3`, `V=14,336`, 100% Pure K-Quant)**: Switch seamlessly between **`kaeru-large`** (97.7M), **`kaeru-medium`** (55.9M), and **`kaeru-small`** (33.6M) directly in the Settings UI.
- **Open 5-Axis Diagnostic Benchmark (`Kaeru-Bench v1.0`)**: Transparent, reproducible 1,668-case benchmark (`Dev 1,073` + `Blind 595`) measuring homophone coverage, compound/predicate pairs, 10-domain + long-sentence conversion, bilingual stress, and right-context (`BOR`) disambiguation.

---

## Model Lineup — Kaeru Models (`Large` / `Medium` / `Small`)

All models are published on Hugging Face ([`Yurup/kaeru-models`](https://huggingface.co/Yurup/kaeru-models), CC-BY-SA 4.0) and built on the **Qwen3** architecture with a custom Japanese + English ByteLevel BPE vocabulary (`V=14,336`, JIS Level 1+2 single kanji + English words, BOS-less PUA `\uEE00..\uEE0F` control tokens).

| Model | Tier | Params | Recommended GGUF | **Kaeru-Bench**<br>JP-Core / Bi-All | **AJIMEE**<br>Top-1 (Top-3) / MinCER↓ | `Sweet9`<br>Exact / Relax | **v10 Blind**<br>JP [JIS2] / EN | CPU p50 (4T)<br>`beam` / `greedy` | Best For |
| :--- | :---: |---:| :--- | :---: | :---: | :---: | :---: | :---: | :--- |
| **`kaeru-large`** *(Default)* | ★★★ | 97.7M | `Q5_K_M` (**67.3 MiB**)<br>`Q4_K_M` (**58.2 MiB**) | **87.0 / 84.2** | **89.0–90.0%** (94.5%)<br>**1.03%** | **94.0 / 96.7%** | **85.0% [100%]** / 69–71% | 78.7–96.4ms<br>*(raw 48.6–50.9ms)* | Flagship accuracy (long sentences, JIS2, right-context, bilingual) |
| **`kaeru-medium`** | ★★☆ | 55.9M | `Q5_K_M` (**39.3 MiB**)<br>`Q4_K_M` (**34.7 MiB**) | **82.1 / 80.5** | **81.5%** (91.0%)<br>**2.08%** | 91.0 / 94.7% | 81.0% [96.7%] / 70% | **54.1–87.1ms**<br>*(raw 27.3–41.9ms)* | Balanced everyday speed & accuracy |
| **`kaeru-small`** | ★☆☆ | 33.6M | `Q4_K_M` (**21.2 MiB**)<br>`Q5_K_M` (**23.9 MiB**) | **78.2 / 76.8** | **74.5%** (85.0%)<br>**3.32%** | 90.7 / 92.7% | 76.0% [90.0%] / **74–78%** | **36.0ms**<br>*(raw **15.2ms**)* | Ultra-lightweight laptops & minimal RAM |

> Switch models anytime in **Kaeru IME 設定 → 変換・AI → 変換 AI モデル** (or via `KAERU_MODEL=/path/to/model.gguf`).
> Full cross-model benchmarks (`Kaeru-Bench v1.0`, 1,200-case 7-suite CPU evaluation, thread scaling `1T–6T`, and direct comparisons with `zenz-v3.2` and `sweet-zenz-v1.2`) are in [docs/BENCHMARKS.md](docs/BENCHMARKS.md) and [benchmarks/kaeru_bench/LEADERBOARD.md](benchmarks/kaeru_bench/LEADERBOARD.md).

---

## Open Benchmark: Kaeru-Bench v1.0

Existing benchmarks (e.g., Wikipedia-heavy single-axis suites) hide real-world IME failure modes such as missing homophones in candidate menus, right-context disambiguation (`BOR`), and English over-correction. **Kaeru-Bench v1.0** evaluates **5 axes across 1,668 cases** (`Dev 1,073` + `Blind 595`) with zero external reranker:

| Model (Pure BF16) | **JP-Core** | **Bilingual-All** | **A: 同音網羅**<br>R@10 / FullSet | **B1: 熟語**<br>Top-1 (Pair) | **B2: 述語**<br>Top-1 (Pair) | **C: 10分野**<br>Top-1 (CER↓) | **D: 日英**<br>EnSp / Guard | **E: 左右文脈**<br>With-R (Gain / Top-3) |
| :--- | ---: | ---: | :---: | :---: | :---: | :---: | :---: | :---: |
| **`kaeru-large`** *(97.7M)* | **87.0** | **84.2** | 87.3 / 66.6% | **91.3%** (74.4%) | **94.3%** (87.0%) | **84.4%** (1.99%) | **87.5** / 80.0% | **80.9%** (+36.0pt / **97.8%**) |
| **`kaeru-medium`** *(55.9M)* | **82.1** | **80.5** | 86.2 / 62.0% | 87.4% (65.8%) | 91.1% (78.3%) | 76.8% (3.24%) | **87.5 / 86.7%** | 73.0% (+30.3pt / **97.8%**) |
| **`kaeru-small`** *(33.6M)* | **78.2** | **76.8** | 85.3 / 61.1% | 84.2% (57.3%) | 85.4% (69.6%) | 69.2% (4.26%) | **100.0** / 73.3% | 70.8% (+25.8pt / 94.4%) |
| `zenz-v3.2-small` *(~90M)* | 82.5 | 72.5 | 76.6 / 48.5% | 90.9% (74.4%) | 91.1% (78.3%) | 84.0% (**1.74%**) | 0.0 / 0.0% | 75.3% (+33.7pt / 96.6%) |
| `sweet-zenz-v1.2-small` *(~90M)* | 81.0 | 72.4 | **89.9 / 72.6%** | **91.3%** (75.6%) | 93.5% (84.8%) | 82.7% (1.92%) | 0.0 / 0.0% | 50.6% (+7.9pt / 66.3%) |
| `sweet-zenz-v1.2-xsmall` *(~23M)* | 74.2 | 65.1 | 86.4 / 62.6% | 78.7% (45.1%) | 83.7% (65.2%) | 66.2% (4.68%) | 0.0 / 0.0% | 58.4% (+21.4pt / 87.6%) |
| `zenz-v3.2-xsmall` *(~23M)* | 65.8 | 58.3 | 42.0 / 14.2% | 80.3% (47.6%) | 82.1% (60.9%) | 67.9% (4.58%) | 0.0 / 0.0% | 69.7% (+39.3pt / 94.4%) |

Run or reproduce the leaderboard with one command (see [benchmarks/kaeru_bench/README.md](benchmarks/kaeru_bench/README.md)):

```bash
./scripts/kaeru-bench info
./scripts/kaeru-bench compare --domains
```

---

## Quick Commands (Start Here)

Use the unified root entrypoint (`./kaeru.sh` on macOS & Linux, `.\kaeru.ps1` on Windows):

```bash
# macOS (Apple Silicon / Intel): build KaeruIME.app -> install to ~/Library/Input Methods/
./kaeru.sh install

# macOS: build release tarball into dist/kaeru-ime-macos-<arch>.tar.gz
./kaeru.sh package
```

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
| **Unified CLI (macOS / Linux / Windows)** | [`kaeru.sh`](kaeru.sh) / [`kaeru.ps1`](kaeru.ps1) |
| **macOS InputMethodKit Bundle (built output)** | `dist/KaeruIME.app` & `dist/kaeru-ime-macos-arm64.tar.gz` |
| **macOS Builder / Installer Source** | [`platforms/macos/build-macos.sh`](platforms/macos/build-macos.sh) & [`platforms/macos/install-macos.sh`](platforms/macos/install-macos.sh) |
| **macOS Installed Runtime** | `~/Library/Input Methods/KaeruIME.app` + `~/Library/Application Support/kaeru-ime/` |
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
│   ├── macos/                  # Native macOS InputMethodKit (`KaeruIME.app`), Metal-ready launcher & installer
│   ├── linux/                  # Native Linux IBus launcher & GNOME install/uninstall scripts
│   └── windows/
│       ├── kaeru-tsf/          # Native Windows 11 TSF COM DLL (`kaeru_tsf.dll`, Win+Space, AppContainer-safe)
│       ├── installer/          # Inno Setup (`kaeru-ime.iss`) & post-install/pre-uninstall hooks
│       └── scripts/            # PowerShell install / uninstall / Named Pipe server startup scripts
├── apps/kaeru-settings/        # Cross-platform desktop Settings UI (Tauri 2 + TypeScript)
├── data/                       # BSD-3-Clause runtime tables (`symbols.tsv`, `itaiji_variants.tsv`, `extra_dict.tsv`)
├── tools/                      # Offline builders (`build_lexicon.py`, `build_knowledge_graph.py`)
├── benchmarks/                 # 7 production suites (1,200 cases) + Kaeru-Bench v1.0 (1,668 cases)
├── scripts/kaeru-bench         # Open Kaeru-Bench v1.0 CLI (`eval`, `compare`, `inspect`, `rebuild`)
├── training/                   # Reproducible tokenizer / pretrain / SFT / KD / DPO / GGUF export pipeline
├── docs/                       # Benchmark reports (`BENCHMARKS.md`)
├── scripts/release/            # Release packagers (Linux / Windows / Lexicon) & model downloader
├── licenses/                   # Full upstream LICENSE & LEGAL texts bundled into release archives
└── tests/                      # Rust integration tests + live IBus E2E suite
```

---

## Key Features

- **Bidirectional Context-Aware Conversion**: Reads surrounding text (`left_context` + `right_context` via `\uEE02` / `\uEE07`) on **macOS (InputMethodKit)**, **Windows (TSF `ITfContext`)**, and **Linux (IBus)** to disambiguate homophones via neural scoring + Micro-GraphRAG (`ご飯を食べるときに` + `はし` → `箸`, `川の` + `はし` → `橋`).
- **Hybrid Bilingual English Assistance**: Combines Kaeru's native `\uEE0A` (predict) / `\uEE0B` (spell & confusable disambiguation) neural pass with a `<0.2ms` Pure-Rust SymSpell + real-human-typo + bigram engine (**100%** `en_in_jp`, **90–95%** `en_spell`, **100%** clean-English guard).
- **Strict Rank-2+ Typo Guard**: Recovers accidental Japanese typos via confidence-gated neural repair while guaranteeing Rank #1 always respects exact readings (`CandidatePool`).
- **Inline Prediction & Zero-Query Bigrams**: Tab-completes phrases inline (`chip` or `ghost` mode), learns personal bigrams locally, and auto-detects temporary ASCII input seamlessly.
- **Standard Japanese IME Keybindings**: JIS X 4063 / Mozc-compatible romaji (`nn` / `xn` / `n'` → `ん`), `Space` conversion, `Shift+Left/Right` bunsetsu resizing, `Ctrl+U/I/O/P/T` & `F6–F10` kana/width transforms, `Alt+Z` / `Ctrl+Shift+R` retroactive context fix.
- **Native Settings App**: Switch AI models (`Kaeru Large` / `Kaeru Medium` / `Kaeru Small`), toggle live conversion & GPU offload, manage user dictionaries (TSV/CSV), proofreading profiles, and local stats via `kaeru-settings`.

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
# Linux / macOS — choose large (default), medium, small, or zenz
./scripts/release/download-model.sh large
```

```powershell
# Windows — choose large (default), medium, small, or zenz
.\scripts\release\download-model.ps1 -Tier large
```

### 3. Install & Run

**macOS (InputMethodKit):**
```bash
./kaeru.sh install
# System Settings -> Keyboard -> Text Input -> Input Sources -> Edit... -> '+' -> Japanese -> Kaeru IME
```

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

# macOS arm64 / x86_64 release archive (dist/kaeru-ime-macos-<arch>.tar.gz)
./scripts/release/package-macos.sh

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
- **Neural Models (`kaeru-large` / `kaeru-medium` / `kaeru-small` & upstream `zenz-v3.2-small`)**: **CC-BY-SA 4.0** — NOT redistributed in this repository or in release archives; downloaded separately from Hugging Face.

See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) and [`licenses/`](licenses/) for full attribution and license texts.
