<div align="center">
  <img src="apps/kaeru-settings/public/icon.png" alt="" width="80" height="80" />
  <h1>Kaeru IME</h1>
  <p><a href="README.md">日本語</a> | English</p>
  <p><strong>AI-powered Japanese input that works offline</strong></p>
  <p><a href="#installation">Installation</a> · <a href="#try-it">Try it</a> · <a href="https://huggingface.co/Yurup/kaeru-models-v2">Hugging Face</a></p>
</div>

<p align="center">
  <img src="docs/images/settings-light.png" alt="Light theme in Kaeru Settings with live conversion enabled and Kaeru Large selected." width="384" />
  <img src="docs/images/settings-dark.png" alt="Dark theme in Kaeru Settings with live conversion enabled and Kaeru Large selected." width="384" />
</p>

- **Context-aware conversion** — Kaeru uses the words around はし to choose between 橋を渡る (cross a bridge) and 箸を使う (use chopsticks).
- **Japanese and English** — Type `pythondekaku` and select “Pythonで書く” without switching input modes.

## Installation

Choose **one** method for your OS. The installer sets up the dictionary and **Kaeru v2** (~20 MB weights; ~98 MiB compressed / ~288 MiB unpacked pack including read-only lexicons). Upgrading from `v0.3.x` starts cleanly in lexical mode and offers a one-click **モデルをダウンロード** button in Kaeru Settings.

| OS | System | Switch input |
| --- | --- | --- |
| macOS | Apple Silicon, macOS 14 or later | Select **Kaeru** in the input menu. |
| Windows 11 | x64 | Press `Win + Space` and select **Kaeru IME**. |
| Linux | Ubuntu / Debian, x86_64, GNOME with IBus | Press `Super + Space` and select **Kaeru IME**. |

If Kaeru is missing on macOS or Linux, add it under Settings → Keyboard → Input Sources.

### Terminal (macOS / Linux)

1. Open a terminal.
2. Run **one** of the following commands.

**Homebrew (macOS)**

```bash
brew install --cask yuru-lab/tap/kaeru-ime
```

**Install script (macOS / Linux)**

```bash
curl -fsSL https://raw.githubusercontent.com/yuru-lab/kaeru-ime/main/install.sh | bash
```

### GitHub Releases

1. Open the [latest release][release].
2. Under **Assets**, download one file for your OS.
3. Follow the steps for that file.

| File | Steps |
| --- | --- |
| **Windows 11**<br>`KaeruIME-Setup-…-x64.exe` | Double-click the file and follow the installer prompts. |
| **Windows 11**<br>[`kaeru-ime-windows-x64.zip`][win] | Extract the ZIP and double-click `Install-KaeruIME.bat`. |
| **macOS / Linux**<br>[`kaeru-ime-macos-arm64.tar.gz`][mac]<br>[`kaeru-ime-linux-x64.tar.gz`][linux] | Extract the archive and run the tar.gz command below. |
| **Linux**<br>`kaeru-ime_…_amd64.deb` | Rename the file to `kaeru-ime.deb` and run the .deb command below. |

**tar.gz** — Run in the extracted folder.

```bash
./install.sh
```

**.deb** — Run in the download folder.

```bash
sudo apt install ./kaeru-ime.deb
```

### Install from source

Run the command for your OS from the repository root.

**macOS / Linux**

```bash
./kaeru.sh install
```

**Windows (PowerShell)**

```powershell
.\kaeru.ps1 installer -Run
```

## Try it

In hiragana mode, try converting “はしをわたる” to “橋を渡る” (cross a bridge). These screenshots show Linux with IBus.

| Action | Text field |
| --- | --- |
| 1. Type `hashiwowataru` | ![Hiragana input はしをわたる](docs/images/ibus-reading.png) |
| 2. Convert with `Space` | ![橋を渡る with 橋を selected](docs/images/ibus-conversion.png) |
| 3. Confirm with `Enter` | ![Confirmed text 橋を渡る](docs/images/ibus-commit.png) |

To convert as you type, open Kaeru Settings and select **ライブ変換** under **入力と変換**. Automatic conversion starts at three characters in the Japanese reading. For shorter readings such as ねえ, press `Enter` to keep the reading or `Space` to convert it.

### Updates

By default, Kaeru Settings checks GitHub once on launch for a stable release. Under **詳細設定**, you can use **更新を確認** even when automatic checks are off. Checks send no input, dictionaries, learning history or settings.

When a new version is available, select **アップデート**. For recovery, the first upgrade can send the installed version to GitHub and download up to two versions.

## AI model

| Model | Weight size | Pack download (unpacked) | Highlights |
| --- | ---: | ---: | --- |
| **Kaeru v2 (`kaeru-v2-20m`)** | 19.9 MiB | ~98.1 MiB (~288 MiB) | Pure Rust inference (Explorer 1.5 MiB + Dual-Mode CharLM 18.4 MiB + read-only auxiliary lexicons) with zero C++ runtime dependencies, fast startup, and low memory usage |

You can toggle AI conversion on or off live under **入力と変換 → AIで変換候補を並べ替える** without restarting the engine. If the model pack is missing, download it from Kaeru Settings or run `./kaeru.sh model` (`.\kaeru.ps1 model` on Windows) to fetch it from [Hugging Face][models].

[Benchmarks](docs/BENCHMARKS.md) · [Developer docs](docs/README.md) · [License (BSD-3-Clause)](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.md)

[release]: https://github.com/yuru-lab/kaeru-ime/releases/latest
[mac]: https://github.com/yuru-lab/kaeru-ime/releases/latest/download/kaeru-ime-macos-arm64.tar.gz
[win]: https://github.com/yuru-lab/kaeru-ime/releases/latest/download/kaeru-ime-windows-x64.zip
[linux]: https://github.com/yuru-lab/kaeru-ime/releases/latest/download/kaeru-ime-linux-x64.tar.gz
[models]: https://huggingface.co/Yurup/kaeru-models-v2
