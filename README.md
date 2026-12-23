<div align="center">
  <img src="apps/kaeru-settings/public/icon.png" alt="" width="80" height="80" />
  <h1>Kaeru IME</h1>
  <p>日本語 | <a href="README.en.md">English</a></p>
  <p><strong>オフラインで使える、AI 搭載の日本語入力ソフト</strong></p>
  <p><a href="#インストール">インストール</a> · <a href="#使い方">使い方</a> · <a href="https://huggingface.co/Yurup/kaeru-models">Hugging Face</a></p>
</div>

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/settings-dark.png" />
    <img src="docs/images/settings-light.png" alt="Kaeru IME 設定の「入力と変換」でライブ変換を選び、優先するモデルを Kaeru Large に設定した画面" width="560" />
  </picture>
</p>

- **文脈で変換**　同じ「はし」でも「橋を渡る」「箸を使う」と書き分けます。
- **日英混在**　入力モードを切り替えずに、`pythondekaku` から「Pythonで書く」を選べます。

## インストール

お使いの OS に合う方法を **1つ** 選びます。辞書と標準モデル **Kaeru Large** は自動でインストールされます。

| OS | 対応環境 | インストール後の切り替え |
| --- | --- | --- |
| macOS | Apple Silicon・macOS 14 以降 | 入力メニューで **Kaeru** を選択 |
| Windows 11 | x64 | `Win + Space` で **Kaeru IME** を選択 |
| Linux | Ubuntu / Debian・x86_64・GNOME（IBus） | `Super + Space` で **Kaeru IME** を選択 |

macOS・Linux で Kaeru が見つからないときは「設定 → キーボード → 入力ソース」から追加します。

### ターミナルから（macOS / Linux）

1. ターミナルを開きます。
2. 次のコマンドの **どちらか一方** を実行します。

**Homebrew（macOS）**

```bash
brew install --cask yuru-lab/tap/kaeru-ime
```

**インストールスクリプト（macOS / Linux）**

```bash
curl -fsSL https://raw.githubusercontent.com/yuru-lab/kaeru-ime/main/install.sh | bash
```

### GitHub Releases から

1. [最新リリース][release]を開きます。
2. **Assets** からお使いの OS に合うファイルを1つダウンロードします。
3. ファイルに応じて、表の手順でインストールします。

| ファイル | 手順 |
| --- | --- |
| **Windows 11**<br>`KaeruIME-Setup-…-x64.exe` | ダブルクリックし、画面の案内に従う |
| **Windows 11**<br>[`kaeru-ime-windows-x64.zip`][win] | 展開して `Install-KaeruIME.bat` をダブルクリック |
| **macOS / Linux**<br>[`kaeru-ime-macos-arm64.tar.gz`][mac]<br>[`kaeru-ime-linux-x64.tar.gz`][linux] | 展開して下の tar.gz 用コマンドを実行 |
| **Linux**<br>`kaeru-ime_…_amd64.deb` | `kaeru-ime.deb` に名前を変えて下の .deb 用コマンドを実行 |

**tar.gz**　展開したフォルダで実行します。

```bash
./install.sh
```

**.deb**　ダウンロード先のフォルダで実行します。

```bash
sudo apt install ./kaeru-ime.deb
```

### ソースからインストール

リポジトリのルートで、お使いの OS に合うコマンドを実行します。

**macOS / Linux**

```bash
./kaeru.sh install
```

**Windows（PowerShell）**

```powershell
.\kaeru.ps1 installer -Run
```

## 使い方

ひらがな入力で「はしをわたる」を「橋を渡る」に変換してみましょう。画面は Linux（IBus）の例です。

| 操作 | 入力欄 |
| --- | --- |
| 1. `hashiwowataru` と入力 | ![入力中の「はしをわたる」](docs/images/ibus-reading.png) |
| 2. `Space` で変換 | ![変換中の「橋を渡る」。「橋を」が選択された状態](docs/images/ibus-conversion.png) |
| 3. `Enter` で確定 | ![確定した「橋を渡る」](docs/images/ibus-commit.png) |

入力しながら変換するには、設定の「入力と変換」で **ライブ変換** を選びます。

設定アプリは起動時に GitHub で更新を確認します。「詳細設定」でオフにできます。

## AI モデル

| モデル | ファイルサイズ | 選び方 |
| --- | ---: | --- |
| **Kaeru Large**（標準） | 67.3 MiB | 長文や日英混在の文章で精度を重視 |
| **Kaeru Medium** | 39.3 MiB | 変換精度と速度のバランスを重視 |
| **Kaeru Small** | 21.2 MiB | 変換の速さと省メモリを重視 |

**モデルの切り替え**

1. [Hugging Face][models] から追加モデル（CC BY-SA 4.0）をダウンロードします。
2. 設定の「入力と変換 → 優先するモデル」でモデルを選びます。
3. 変換エンジンを再起動します。

[ベンチマーク](docs/BENCHMARKS.md) · [開発資料](docs/README.md) · [ライセンス（BSD-3-Clause）](LICENSE) · [第三者ライセンス](THIRD_PARTY_NOTICES.md)

[release]: https://github.com/yuru-lab/kaeru-ime/releases/latest
[mac]: https://github.com/yuru-lab/kaeru-ime/releases/latest/download/kaeru-ime-macos-arm64.tar.gz
[win]: https://github.com/yuru-lab/kaeru-ime/releases/latest/download/kaeru-ime-windows-x64.zip
[linux]: https://github.com/yuru-lab/kaeru-ime/releases/latest/download/kaeru-ime-linux-x64.tar.gz
[models]: https://huggingface.co/Yurup/kaeru-models
