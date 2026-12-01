# Kaeru IME

**Local-first, Mozc-free Japanese / Bilingual AI IME written in Pure Rust** — running natively on **Linux (IBus)** and **Windows 11 (TSF)** with a single shared Finite State Machine (FSM) core.

- **100% Local & Private**: Zero cloud calls, zero telemetry; neural conversion, context disambiguation, typo recovery, and personal learning run entirely on-device (~210 MiB RSS).
- **Zero Mozc / Zero ONNX**: Powered by `kaeru-engine` (Pure Rust FSM pipeline + zero-copy mmap SudachiDict `.klex` + Micro-GraphRAG `.kgraph` + Pure-Rust `EnglishAssist` + `llama.cpp` FFI).
- **OS-Agnostic Shared Core**: All romaji (`PreeditBuffer`), key state transitions (`InputKeyFsm`), routing (`ConversionRouteFsm`), candidate ranking (`CandidatePool`), and conversion stages (`ConversionPipelineFsm`) live inside `crates/kaeru-engine`. Each OS frontend only translates native keys, reads surrounding text, and renders preedit/candidates.

---

## Quick Commands (Start Here)

Use the unified root entrypoint (`./kaeru.sh` on Linux, `.\kaeru.ps1` on Windows) — no need to hunt through subfolders:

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
├── crates/kaeru-engine/        # OS-agnostic Pure Rust core FSMs, mmap lexicons, GraphRAG, EnglishAssist, llama FFI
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
├── benchmarks/                 # Frozen evaluation datasets for `kaeru-engine-bench`
├── scripts/release/            # Release packagers (Linux / Windows / Lexicon) & Hugging Face model downloader
├── licenses/                   # Full upstream LICENSE & LEGAL texts bundled into release archives
└── tests/                      # Rust integration tests + 19-scenario live IBus E2E suite
```

---

## Key Features

- **Context-Aware Conversion**: Reads surrounding text (`left_context`) from host apps on both Linux (IBus) and Windows (TSF `ITfContext`) and disambiguates homophones via neural scoring + Micro-GraphRAG (`ご飯を食べるときに` + `はし` → `箸`, `川の` + `はし` → `橋`).
- **Bilingual Mixed Sentences**: Seamlessly converts mixed Japanese/English/acronym inputs without switching modes (`rustdetypowotyekku` → `Rustでtypoをチェック`, `kaeruimewotsukattatesutodesu` → `変えるIMEを使ったテストです`).
- **Strict Rank-2+ Typo Guard**: Recovers accidental typos algorithmically while guaranteeing Rank #1 always respects exact readings (`CandidatePool`).
- **Standard Japanese IME Keybindings**: JIS X 4063 / Mozc-compatible romaji (`nn` / `xn` / `n'` → `ん`), `Space` conversion, `Shift+Left/Right` bunsetsu resizing, `Ctrl+U/I/O/P/T` & `F6–F10` kana/width transforms, `Alt+Z` / `Ctrl+Shift+R` retroactive context fix.
- **Native Settings App**: Manage live conversion, user dictionary (TSV/CSV import/export), proofreading style profiles, learning history, and local statistics via `kaeru-settings`.

---

## Install (End Users — Native Installers)

### Windows 11 (`KaeruIME-Setup-0.1.0-x64.exe`)
1. Download **`KaeruIME-Setup-0.1.0-x64.exe`** from GitHub Releases and double-click it.
2. Follow the standard Windows Setup Wizard (automatically registers TSF + `Win+Space`, sets up lexicons, downloads the default `zenz-v3.2-small` model from Hugging Face, and starts the engine).
3. Press **`Win + Space`** → select **Kaeru IME**! Right-click the taskbar **`あ` / `A`** icon → **`Kaeru IME 設定...`** to open Settings.
4. Uninstall anytime from **Windows Settings → Apps → Installed apps → Kaeru IME**.

### Ubuntu / Debian Linux (`kaeru-ime_0.1.0_amd64.deb`)
```bash
sudo apt install ./kaeru-ime_0.1.0_amd64.deb
ibus restart
```
Then add **Kaeru IME** in GNOME Settings → Keyboard → Input Sources (or open **Kaeru IME 設定** from the app launcher). Uninstall anytime with `sudo apt remove kaeru-ime`.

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

### 2. Download Default Model (`zenz-v3.2-small`, CC-BY-SA 4.0)

```bash
# Linux / macOS
./scripts/release/download-model.sh
```

```powershell
# Windows
.\scripts\release\download-model.ps1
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
- **Default Neural Model (`Miwa-Keita/zenz-v3.2-small-gguf`)**: **CC-BY-SA 4.0** — NOT redistributed in this repository or in release archives; downloaded separately from Hugging Face.

See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) and [`licenses/`](licenses/) for full attribution and license texts.
