<div align="center">
  <img src="apps/kaeru-settings/public/icon.png" alt="" width="80" height="80" />
  <h1>Kaeru IME</h1>
  <p>日本語 | <a href="README.en.md">English</a></p>
  <p><strong>オフラインで使える、AI 搭載の日本語入力ソフト</strong></p>
  <p><a href="#macos">macOS</a> · <a href="#windows-11">Windows 11</a> · <a href="#linux">Linux</a>　｜　<a href="https://huggingface.co/Yurup/kaeru-models">Hugging Face</a></p>
</div>

- **文脈で変換**　同じ「はし」でも「橋を渡る」「箸を使う」と書き分けます。
- **日英混在**　入力モードを切り替えずに、`pythondekaku` から「Pythonで書く」を選べます。

## インストール

お使いの OS に合う方法を **1つ** 選びます。辞書と標準モデル **Kaeru Large** は自動でインストールされます。

### macOS

Apple Silicon・macOS 14 以降

**Homebrew**

1. ターミナルを開きます。
2. 次のコマンドを実行します。

   ```bash
   brew install --cask yuru-lab/tap/kaeru-ime
   ```

**インストールスクリプト**

1. ターミナルを開きます。
2. 次のコマンドを実行します。

   ```bash
   curl -fsSL https://raw.githubusercontent.com/yuru-lab/kaeru-ime/main/install.sh | bash
   ```

**手動インストール（tar.gz）**

1. [最新リリース][release]を開きます。
2. **Assets** から [`kaeru-ime-macos-arm64.tar.gz`][mac] をダウンロードします。
3. アーカイブを展開します。
4. 展開したフォルダで次のコマンドを実行します。

   ```bash
   ./install.sh
   ```

**インストール後**　入力メニューで **Kaeru** を選びます。見つからないときは「システム設定 → キーボード → 入力ソース」から追加します。

### Windows 11

**インストーラー（x64 EXE）**

1. [最新リリース][release]を開きます。
2. **Assets** から `KaeruIME-Setup-…-x64.exe` をダウンロードします。
3. ダウンロードしたファイルをダブルクリックします。
4. 画面の案内に従ってインストールします。

**ZIP 版（x64）**

1. [最新リリース][release]を開きます。
2. **Assets** から [`kaeru-ime-windows-x64.zip`][win] をダウンロードします。
3. ZIP ファイルを展開します。
4. 展開したフォルダで `Install-KaeruIME.bat` をダブルクリックします。

**インストール後**　`Win + Space` で **Kaeru IME** を選びます。

### Linux

Ubuntu / Debian・x86_64・GNOME（IBus）

**インストールスクリプト**

1. ターミナルを開きます。
2. 次のコマンドを実行します。

   ```bash
   curl -fsSL https://raw.githubusercontent.com/yuru-lab/kaeru-ime/main/install.sh | bash
   ```

**Debian パッケージ（.deb）**

1. [最新リリース][release]を開きます。
2. **Assets** から `kaeru-ime_…_amd64.deb` をダウンロードします。
3. ファイル名を `kaeru-ime.deb` に変更します。
4. 保存先のフォルダで次のコマンドを実行します。

   ```bash
   sudo apt install ./kaeru-ime.deb
   ```

**手動インストール（tar.gz）**

1. [最新リリース][release]を開きます。
2. **Assets** から [`kaeru-ime-linux-x64.tar.gz`][linux] をダウンロードします。
3. アーカイブを展開します。
4. 展開したフォルダで次のコマンドを実行します。

   ```bash
   ./install.sh
   ```

**インストール後**　`Super + Space` で **Kaeru IME** を選びます。見つからないときは「設定 → キーボード → 入力ソース」から追加します。

### ソースからインストール

1. ターミナルでリポジトリのルートに移動します。
2. お使いの OS に合うコマンドを実行します。

**macOS / Linux**

```bash
./kaeru.sh install
```

**Windows（PowerShell）**

```powershell
.\kaeru.ps1 installer -Run
```

## 使い方

1. ひらがな入力で `hashiwowataru` と打ちます。
2. `Space` で「橋を渡る」に変換します。
3. `Enter` で確定します。

入力しながら変換するには、設定の「入力と変換」で **ライブ変換** を選びます。

<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/settings-dark.png" />
    <img src="docs/images/settings-light.png" alt="Kaeru IME の「入力と変換」画面。通常変換とライブ変換を切り替え、候補を表示するタイミングを選べます。" width="560" />
  </picture>
</p>

### アップデート

設定アプリは既定で起動時に1回、GitHub で安定版を確認します。「詳細設定」で自動確認をオフにしても、**更新を確認** ボタンを使えます。確認時に入力内容・辞書・学習履歴・設定値は送信しません。

新しい版が見つかったら **アップデート** を押します。初回の更新では復旧用に現在のバージョンも GitHub に伝え、最大2バージョン分を取得します。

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
