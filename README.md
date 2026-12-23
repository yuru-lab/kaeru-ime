<div align="center">
  <img src="apps/kaeru-settings/public/icon.png" alt="Kaeru IME" width="96" height="96" />
  <h1>Kaeru IME</h1>
  <p>日本語 | <a href="README.en.md">English</a></p>
  <p><strong>100% ローカルで動く Pure Rust 製の日本語／日英 AI IME（macOS / Windows 11 / Linux）</strong></p>
</div>

| ライトテーマ（Kaeru IME 設定） | ダークテーマ（Kaeru IME 設定） |
| :---: | :---: |
| <img src="docs/images/settings-light.png" alt="Kaeru IME 設定（ライトテーマ）" width="420" /> | <img src="docs/images/settings-dark.png" alt="Kaeru IME 設定（ダークテーマ）" width="420" /> |

- **入力処理は完全ローカル**: 変換・予測・学習はすべて端末内で完結（クラウド送信・テレメトリなし）。
- **本体の更新**　既定では設定の起動時に 1 回、GitHub で安定版を確認します。「詳細設定」で「起動時に自動で更新を確認」をオフにしても、「更新を確認」ボタンで手動確認できます。確認時に入力内容・辞書・学習履歴・設定値は送信しません。
- **左右文脈＋日英対応**: カーソル前後の文脈から同音異義語を判別し、日本語中の英単語・スペル修正にも対応。
- **3 OS ネイティブ動作**: macOS（InputMethodKit）・Windows 11（TSF）・Linux（IBus）を単一の Rust コアでサポート。
- **選べる 3 階層 AI モデル**: `Kaeru Large`（標準）・`Kaeru Medium`・`Kaeru Small` を設定画面から切り替え可能。

---

## アップデート

新しい版が表示されたら「アップデート」を押します。署名付きの自動更新に対応する環境では、進捗を表示し、確認が済むと Kaeru IME と設定アプリが自動で再起動します。OS が許可を求めた場合は画面に従ってください。入力中の文字や設定の編集は先に確定してください。

初回は復旧用に現在の版も GitHub に伝え、最大 2 バージョン分を取得します。公式ページが開いた場合は、導入時と同じ形式で更新してください。Windows で使用中と表示されたら、入力を終えて Kaeru を使っているアプリを閉じてから再試行してください。

## インストール手順

> [!NOTE]
> 既定の AI モデル（`kaeru-large`, 約 67 MiB, CC BY-SA 4.0）と辞書は **インストール時に自動でセットアップされます**。手動でモデルをダウンロードする必要はありません。

### macOS（Apple Silicon, macOS 14 Sonoma 以降）

1. ターミナルを開き、以下を実行します（Homebrew でも可）。
   ```bash
   curl -fsSL https://raw.githubusercontent.com/yuru-lab/kaeru-ime/main/install.sh | bash
   ```
   <details>
   <summary>Homebrew / 手動アーカイブで入れる場合</summary>

   ```bash
   # Homebrew Cask
   brew install --cask yuru-lab/tap/kaeru-ime
   ```
   ```bash
   # GitHub Releases の tar.gz から手動導入
   tar -xzf kaeru-ime-macos-arm64.tar.gz
   cd kaeru-ime-macos-arm64
   ./install.sh
   ```
   </details>
2. 入力ソースに **Kaeru** が自動追加されます（出てこない場合は **システム設定 → キーボード → テキスト入力 → 入力ソース → 編集… → `+` → 日本語 → Kaeru** を追加。アイコンの「か」がひらがな、「A」が英字です）。
3. 設定変更は `~/Applications/Kaeru Settings.app` から開けます。

---

### Windows 11（x64）

1. [GitHub Releases](https://github.com/yuru-lab/kaeru-ime/releases) から **`KaeruIME-Setup-0.2.0-x64.exe`** をダウンロードします。
2. ダブルクリックしてウィザードを進めます。モデルの取得と常駐プロセスの起動も行います。
3. `Win + Space` で **Kaeru IME** を選択して使い始めます。
   更新前から開いていたアプリで、タスクバーの「あ」または「A」を右クリックしてもメニューが出ない、または旧メニューが出る場合は、作業を保存してそのアプリを終了し、開き直してください。読み込み済みの DLL が残ることがあります。
4. タスクバーの「あ」または「A」を右クリックすると、「ライブ変換」を切り替えたり「Kaeru IME 設定...」を開いたりできます。変換方式は設定画面の「入力と変換」でも変更できます。
   <details>
   <summary>ZIP 版（ポータブル）を使う場合</summary>

   `kaeru-ime-windows-x64.zip` を展開し、`Install-KaeruIME.bat` をダブルクリックします。
   </details>

---

### Linux（Ubuntu / Debian / GNOME IBus）

1. ターミナルを開き、以下を実行します。
   ```bash
   curl -fsSL https://raw.githubusercontent.com/yuru-lab/kaeru-ime/main/install.sh | bash
   ```
   <details>
   <summary>.deb / tar.gz を手動で入れる場合</summary>

   ```bash
   # .deb パッケージ
   sudo apt install ./kaeru-ime_0.2.0_amd64.deb
   ```
   ```bash
   # tar.gz アーカイブ
   tar -xzf kaeru-ime-linux-x64.tar.gz
   cd kaeru-ime-linux-x64
   ./install.sh
   ```
   </details>
2. `Super + Space` で **Kaeru IME** を選択します（候補に出ない場合は一度ログアウト／再ログインするか、**設定 → キーボード → 入力ソース** から追加してください）。
3. 設定変更はアプリ一覧の **Kaeru IME 設定** から開けます。

---

## 基本操作・設定

| 操作 | 動作 |
| :--- | :--- |
| `Space` | ひらがな入力で未確定文字がないときは全角スペース、入力中は変換、変換中は候補選択 |
| `Shift + Space` | ひらがな入力で未確定文字がないときは半角スペース |
| `Shift + ← / →` | 文節の区切り変更 |
| `Tab` | インライン予測の確定（※ターミナル・IDE では自動オフ） |
| `F6`〜`F10` / `Ctrl + U/I/O/P/T` | ひらがな・カタカナ・半角/全角変換 |
| `Alt + Z` / `Ctrl + Shift + R` | 確定直後の同音異義語を後続文脈でやり直す |

- **英数変換**　全角は `F9` / `Ctrl + P`、半角は `F10` / `Ctrl + T` です。同じ幅で繰り返すと、小文字 → 大文字 → 先頭のみ大文字 → 小文字と切り替わります。削除・途中編集や `Space` での全文変換後も使えます。幅を変えたときや次の入力では小文字から始まります。
- **短い言葉の変換**　文頭の「あと」「どう？」はかなを、「ゆめの」は「夢の」を優先します。`Space` で別の表記も選べます。ユーザー辞書に登録した表記が優先されます。
- **ユーザー辞書**　設定の「ユーザー辞書」で左の辞書を選ぶと、右に単語が10件ずつ表示されます。よみ・単語で検索し、表の下の番号でページを移動できます。
  - 「＋ 単語を登録」で単語とよみを入力します。登録先の初期値は選択中の辞書です。「続けて登録する」にチェックを入れると、同じ辞書に次の単語を登録できます。
  - 「＋ 新しい辞書」で最初の単語と辞書名を一緒に登録します。鉛筆アイコンから単語・よみ・登録先を変更できます。
  - 名前付きの辞書は最後の単語を移動・削除すると消えます。辞書名のない単語をまとめる「未分類」は、0件でも表示されます。
  - TSVコピーの対象は全辞書のよみ・表記・品詞です。辞書名は含みません。辞書の分類に対応していないバージョンで設定を保存すると、辞書名が失われることがあります。
- **ライブ変換の切替**: **Kaeru IME 設定 → 入力と変換 → 変換方式**（macOS はメニューバーの入力メニュー → **ライブ変換** でも切替でき、設定画面と同じ値になります）
- **AI モデルの切替**: **Kaeru IME 設定 → 入力と変換 → AI変換の設定 → 優先するモデル**
  - 追加モデル（`medium` / `small`）は [Hugging Face](https://huggingface.co/Yurup/kaeru-models) から取得できます（ソース取得済みの場合は下の開発者向け手順のスクリプトも利用可）。

---

## AI モデル一覧（Kaeru Models）

Hugging Face（[`Yurup/kaeru-models`](https://huggingface.co/Yurup/kaeru-models), CC BY-SA 4.0）にて公開しています。

| モデル | 推奨 GGUF | **Kaeru-Bench**<br>JP-Core / Bilingual-All | **AJIMEE**<br>Top-1 / MinCER↓ | CPU 速度 (4T)<br>`beam` / `greedy` | 用途 |
| :--- | :--- | :---: | :---: | :---: | :--- |
| **`kaeru-large`** *（既定）* | `Q5_K_M` **67.3 MiB** | **87.0 / 84.2** | **89.0% / 1.03%** | 96ms / 51ms | 最高精度（長文・JIS 第2水準漢字・右文脈・日英） |
| **`kaeru-medium`** | `Q5_K_M` **39.3 MiB** | 82.1 / 80.5 | 81.5% / 2.08% | 87ms / 42ms | 速度と精度のバランス |
| **`kaeru-small`** | `Q4_K_M` **21.2 MiB** | 78.2 / 76.8 | 74.5% / 3.32% | **36ms / 15ms** | 省メモリ・軽量ノートPC向け |

※ Kaeru-Bench（`JP-Core`＝日本語総合点 / `Bilingual-All`＝日英総合点）は量子化前モデル（BF16・貪欲法）のスコア、AJIMEE（第 1 候補一致率 / 最小文字誤り率 `MinCER↓`）と CPU 速度（中央値・4 スレッド・Core i5-12600）は推奨 GGUF の実測値です（Kaeru IME 本体の既定は `beam`）。

詳細は [docs/BENCHMARKS.md](docs/BENCHMARKS.md) と [benchmarks/kaeru_bench/LEADERBOARD.md](benchmarks/kaeru_bench/LEADERBOARD.md)（全 1,668 問・公開評価 1,073 問の **Kaeru-Bench v1.0** および `zenz-v3.2` / `sweet-zenz-v1.2` 比較）を参照してください。

---

<details>
<summary>開発者向け: ソースからのビルド・ベンチマーク実行</summary>

### ソースからビルド & 導入

```bash
# macOS / Linux
./kaeru.sh install
```

```powershell
# Windows（PowerShell）
.\kaeru.ps1 installer -Run
```

### パッケージ生成

| 対象 OS | コマンド | 出力（`dist/`） |
| :--- | :--- | :--- |
| macOS | `./kaeru.sh package` | `kaeru-ime-macos-<arch>.tar.gz` |
| Windows | `.\kaeru.ps1 installer` | `KaeruIME-Setup-<version>-x64.exe` |
| Linux | `./kaeru.sh package` | `kaeru-ime_<version>_amd64.deb`, `kaeru-ime-linux-x64.tar.gz` |

### 追加モデルの取得（`medium` / `small`）

```bash
# macOS / Linux
./scripts/release/download-model.sh medium   # または small
```

```powershell
# Windows（PowerShell）
.\scripts\release\download-model.ps1 -Tier medium   # または small
```

### Kaeru-Bench v1.0 リーダーボード確認

```bash
./scripts/kaeru-bench info
./scripts/kaeru-bench compare --domains
```

</details>

---

## ライセンス

- **Kaeru IME ソースコード・`data/*.tsv`**: [BSD-3-Clause](LICENSE)
- **辞書パック（`kaeru-lexicon`）**: Apache-2.0（SudachiDict）、ODC-By 1.0（FineWeb-2）、MIT（SymSpell）
- **推論ランタイム（`llama.cpp`）**: MIT
- **AI モデル重み（`kaeru-large` / `medium` / `small`）**: **CC BY-SA 4.0**（本リポジトリおよび配布アーカイブには同梱せず、インストール時に Hugging Face から個別取得）

詳細は [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) および [`licenses/`](licenses/) を参照してください。
