<div align="center">
  <img src="apps/kaeru-settings/public/icon.png" alt="Kaeru IME" width="96" height="96" />
  <h1>Kaeru IME</h1>
  <p><a href="README.md">日本語</a> | English</p>
  <p><strong>100% Local Japanese / Bilingual AI IME written in Pure Rust (macOS / Windows 11 / Linux)</strong></p>
</div>

| Light Theme (Kaeru IME Settings) | Dark Theme (Kaeru IME Settings) |
| :---: | :---: |
| <img src="docs/images/settings-light.png" alt="Kaeru IME Settings (Light Theme)" width="420" /> | <img src="docs/images/settings-dark.png" alt="Kaeru IME Settings (Dark Theme)" width="420" /> |

- **100% Local & Private**: Zero cloud calls, zero telemetry; conversion, prediction, and learning run entirely on-device.
- **Bidirectional Context + Bilingual**: Uses both left and right surrounding text for homophones, plus native English completion and typo repair.
- **Native on 3 OSes**: Single shared Rust FSM core powering macOS (InputMethodKit), Windows 11 (TSF), and Linux (IBus).
- **3-Tier Custom Models**: Switch between `Kaeru Large` (default), `Kaeru Medium`, and `Kaeru Small` directly in Settings.

---

## Installation

> [!NOTE]
> The default AI model (`kaeru-large`, ~67 MiB, CC-BY-SA 4.0) and lexicon are **automatically set up during installation**. No manual model download is required.

### macOS (Apple Silicon)

1. Open Terminal and run:
   ```bash
   curl -fsSL https://raw.githubusercontent.com/yuru-lab/kaeru-ime/main/install.sh | bash
   ```
   <details>
   <summary>Install via Homebrew or manual archive</summary>

   ```bash
   # Homebrew Cask
   brew install --cask yuru-lab/tap/kaeru-ime
   ```
   ```bash
   # Manual tar.gz from GitHub Releases
   tar -xzf kaeru-ime-macos-arm64.tar.gz
   cd kaeru-ime-macos-arm64
   ./install.sh
   ```
   </details>
2. **Kaeru** is registered automatically in Input Sources (if it doesn't appear immediately, add **Japanese → Kaeru IME** in **System Settings → Keyboard → Text Input → Input Sources → Edit... → `+`**).
3. Open `~/Applications/Kaeru Settings.app` anytime to configure Kaeru IME.

---

### Windows 11 (x64)

1. Download **`KaeruIME-Setup-0.1.0-x64.exe`** from [GitHub Releases](https://github.com/yuru-lab/kaeru-ime/releases).
2. Double-click to run the setup wizard (registers TSF, downloads `kaeru-large`, and starts the resident engine with zero reboot).
3. Press `Win + Space` and select **Kaeru IME**.
   <details>
   <summary>Portable ZIP install</summary>

   Extract `kaeru-ime-windows-x64.zip` and double-click `Install-KaeruIME.bat`.
   </details>

---

### Linux (Ubuntu / Debian / GNOME IBus)

1. Open a terminal and run:
   ```bash
   curl -fsSL https://raw.githubusercontent.com/yuru-lab/kaeru-ime/main/install.sh | bash
   ```
   <details>
   <summary>Install via .deb or tar.gz manually</summary>

   ```bash
   # .deb package
   sudo apt install ./kaeru-ime_0.1.0_amd64.deb
   ```
   ```bash
   # tar.gz archive
   tar -xzf kaeru-ime-linux-x64.tar.gz
   cd kaeru-ime-linux-x64
   ./install.sh
   ```
   </details>
2. Press `Super + Space` and select **Kaeru IME** (if it doesn't appear immediately, log out and back in once or add it in **Settings → Keyboard → Input Sources**).
3. Open **Kaeru IME 設定** from your application launcher to customize settings.

---

## Basic Shortcuts & Settings

| Shortcut | Action |
| :--- | :--- |
| `Space` | Convert / cycle candidates |
| `Shift + Left / Right` | Resize bunsetsu segment |
| `Tab` | Accept inline prediction *(auto-suppressed in terminals & IDEs)* |
| `F6`–`F10` / `Ctrl + U/I/O/P/T` | Hiragana / Katakana / width transforms |
| `Alt + Z` / `Ctrl + Shift + R` | Retroactively fix previous homophone using following context |

- **Toggle Live Conversion**: **Kaeru IME 設定 → 入力と変換 → 変換方式**
- **Switch AI Model**: **Kaeru IME 設定 → 入力と変換 → AI変換の設定 → 優先するモデル**
  - To pre-download optional `medium` or `small` tiers:
    - macOS / Linux: `./scripts/release/download-model.sh medium` (or `small`)
    - Windows: `.\scripts\release\download-model.ps1 -Tier medium` (or `small`)

---

## AI Models (Kaeru Models)

Published on Hugging Face ([`Yurup/kaeru-models`](https://huggingface.co/Yurup/kaeru-models), CC-BY-SA 4.0):

| Model | Recommended GGUF | **Kaeru-Bench**<br>JP-Core / Bi-All | **AJIMEE**<br>Top-1 / MinCER↓ | CPU p50 (4T)<br>`beam` / `greedy` | Best For |
| :--- | :--- | :---: | :---: | :---: | :--- |
| **`kaeru-large`** *(Default)* | `Q5_K_M` **67.3 MiB** | **87.0 / 84.2** | **89.0%** / **1.03%** | 96ms / 51ms | Flagship accuracy (long text, JIS2, right-context, bilingual) |
| **`kaeru-medium`** | `Q5_K_M` **39.3 MiB** | **82.1 / 80.5** | **81.5%** / **2.08%** | 87ms / 42ms | Everyday balance of speed & accuracy |
| **`kaeru-small`** | `Q4_K_M` **21.2 MiB** | **78.2 / 76.8** | **74.5%** / **3.32%** | **36ms / 15ms** | Ultra-lightweight laptops & minimal RAM |

See [docs/BENCHMARKS.md](docs/BENCHMARKS.md) and [benchmarks/kaeru_bench/LEADERBOARD.md](benchmarks/kaeru_bench/LEADERBOARD.md) for the full 5-axis 1,668-case **Kaeru-Bench v1.0** report and comparisons against `zenz-v3.2` and `sweet-zenz-v1.2`.

---

<details>
<summary>For Developers: Build from Source & Run Benchmarks</summary>

### Build & Install from Source

```bash
# macOS / Linux
./kaeru.sh install
```

```powershell
# Windows (PowerShell)
.\kaeru.ps1 installer -Run
```

### Build Release Packages

| Platform | Command | Output (`dist/`) |
| :--- | :--- | :--- |
| macOS | `./kaeru.sh package` | `kaeru-ime-macos-<arch>.tar.gz` |
| Windows | `.\kaeru.ps1 installer` | `KaeruIME-Setup-0.1.0-x64.exe` |
| Linux | `./kaeru.sh package` | `kaeru-ime_0.1.0_amd64.deb`, `kaeru-ime-linux-x64.tar.gz` |

### Inspect Kaeru-Bench v1.0

```bash
./scripts/kaeru-bench info
./scripts/kaeru-bench compare --domains
```

</details>

---

## Licensing

- **Kaeru IME Source Code & `data/*.tsv`**: [BSD-3-Clause](LICENSE)
- **Lexicon Pack (`kaeru-lexicon`)**: Apache-2.0 (SudachiDict + `LEGAL`), ODC-By 1.0 (FineWeb-2), MIT (SymSpell)
- **Inference Runtime (`llama.cpp`)**: MIT
- **AI Model Weights (`kaeru-large` / `medium` / `small`)**: **CC-BY-SA 4.0** (never bundled in this repo or release archives; downloaded separately from Hugging Face during install)

See [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) and [`licenses/`](licenses/) for full notices.
