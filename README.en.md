<div align="center">
  <img src="apps/kaeru-settings/public/icon.png" alt="" width="80" height="80" />
  <h1>Kaeru IME</h1>
  <p><a href="README.md">日本語</a> | English</p>
  <p><strong>AI-powered Japanese input that works offline</strong></p>
  <p><a href="#macos">macOS</a> · <a href="#windows-11">Windows 11</a> · <a href="#linux">Linux</a>　｜　<a href="https://huggingface.co/Yurup/kaeru-models">Hugging Face</a></p>
</div>

- **Context-aware conversion** — Kaeru uses the words around はし to choose between 橋を渡る (cross a bridge) and 箸を使う (use chopsticks).
- **Japanese and English** — Type `pythondekaku` and select “Pythonで書く” without switching input modes.

## Installation

Choose **one** method for your OS. The installer sets up the dictionary and the default model, **Kaeru Large**.

### macOS

Apple Silicon · macOS 14 or later

**Homebrew**

1. Open a terminal.
2. Run the following command.

   ```bash
   brew install --cask yuru-lab/tap/kaeru-ime
   ```

**Install script**

1. Open a terminal.
2. Run the following command.

   ```bash
   curl -fsSL https://raw.githubusercontent.com/yuru-lab/kaeru-ime/main/install.sh | bash
   ```

**Manual install (tar.gz)**

1. Open the [latest release][release].
2. Under **Assets**, download [`kaeru-ime-macos-arm64.tar.gz`][mac].
3. Extract the archive.
4. Run the following command in the extracted folder.

   ```bash
   ./install.sh
   ```

**After installation** — Select **Kaeru** in the input menu. If it's missing, add it under System Settings → Keyboard → Input Sources.

### Windows 11

**Installer (x64 EXE)**

1. Open the [latest release][release].
2. Under **Assets**, download `KaeruIME-Setup-…-x64.exe`.
3. Double-click the downloaded file.
4. Follow the installer prompts.

**ZIP archive (x64)**

1. Open the [latest release][release].
2. Under **Assets**, download [`kaeru-ime-windows-x64.zip`][win].
3. Extract the ZIP file.
4. Double-click `Install-KaeruIME.bat` in the extracted folder.

**After installation** — Press `Win + Space` and select **Kaeru IME**.

### Linux

Ubuntu / Debian · x86_64 · GNOME with IBus

**Install script**

1. Open a terminal.
2. Run the following command.

   ```bash
   curl -fsSL https://raw.githubusercontent.com/yuru-lab/kaeru-ime/main/install.sh | bash
   ```

**Debian package (.deb)**

1. Open the [latest release][release].
2. Under **Assets**, download `kaeru-ime_…_amd64.deb`.
3. Rename the file to `kaeru-ime.deb`.
4. Run the following command in the download folder.

   ```bash
   sudo apt install ./kaeru-ime.deb
   ```

**Manual install (tar.gz)**

1. Open the [latest release][release].
2. Under **Assets**, download [`kaeru-ime-linux-x64.tar.gz`][linux].
3. Extract the archive.
4. Run the following command in the extracted folder.

   ```bash
   ./install.sh
   ```

**After installation** — Press `Super + Space` and select **Kaeru IME**. If it's missing, add it under Settings → Keyboard → Input Sources.

### Install from source

1. In a terminal, go to the repository root.
2. Run the command for your OS.

**macOS / Linux**

```bash
./kaeru.sh install
```

**Windows (PowerShell)**

```powershell
.\kaeru.ps1 installer -Run
```

## Try it

1. In hiragana mode, type `hashiwowataru`.
2. Press `Space` to convert it to 橋を渡る.
3. Press `Enter` to confirm.

To convert as you type, open Kaeru Settings and select **ライブ変換** under **入力と変換**.

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/settings-dark.png" />
    <img src="docs/images/settings-light.png" alt="Kaeru input settings with standard and live conversion modes and options for when to show suggestions." width="560" />
  </picture>
</p>

### Updates

By default, Kaeru Settings checks GitHub once on launch for a stable release. Under **詳細設定**, you can use **更新を確認** even when automatic checks are off. Checks send no input, dictionaries, learning history or settings.

When a new version is available, select **アップデート**. For recovery, the first upgrade can send the installed version to GitHub and download up to two versions.

## AI models

| Model | File size | Best for |
| --- | ---: | --- |
| **Kaeru Large** (default) | 67.3 MiB | Accuracy in long sentences and mixed Japanese and English text |
| **Kaeru Medium** | 39.3 MiB | A balance of accuracy and speed |
| **Kaeru Small** | 21.2 MiB | Fast conversion and low memory use |

**Switch models**

1. Download an additional model from [Hugging Face][models] (CC BY-SA 4.0).
2. In Kaeru Settings, select the model under **入力と変換 → 優先するモデル**.
3. Restart the conversion engine.

[Benchmarks](docs/BENCHMARKS.md) · [Developer docs](docs/README.md) · [License (BSD-3-Clause)](LICENSE) · [Third-party notices](THIRD_PARTY_NOTICES.md)

[release]: https://github.com/yuru-lab/kaeru-ime/releases/latest
[mac]: https://github.com/yuru-lab/kaeru-ime/releases/latest/download/kaeru-ime-macos-arm64.tar.gz
[win]: https://github.com/yuru-lab/kaeru-ime/releases/latest/download/kaeru-ime-windows-x64.zip
[linux]: https://github.com/yuru-lab/kaeru-ime/releases/latest/download/kaeru-ime-linux-x64.tar.gz
[models]: https://huggingface.co/Yurup/kaeru-models
