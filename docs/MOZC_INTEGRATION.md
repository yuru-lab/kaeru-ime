# Mozc 接続の設計と次の実装

## 現状

Rust 側の非同期パイプラインに加え、固定 commit の実 Mozc converter／OSS 辞書をビルドし、JSON スナップショットで実候補を Rust に渡す最小接続を実証しました。結果は `MOZC_STAGE_RESULTS.md`、形式は `MOZC_SNAPSHOT_PROTOCOL.md` に記録しています。その後、Mozc とモデルを常駐化し、入力を引数へ出さない専用パイプと Rust 制御につなぎました。現在の契約は `RESIDENT_IPC.md`、実測は `RESIDENT_STAGE_RESULTS.md` を参照してください。さらに Linux IBus フレームワーク向けの最小ブリッジ（`src/ibus.rs`: `kaeru-ime ibus` および `kaeru-ime ibus-stdio`）を実装し、隔離された `ibus-daemon` セッション上で実 Mozc＋常駐 zenz を使ったプリエディット表示・候補ウィンドウ・非同期 AI 再順位付け・複数コンテキスト分離・パスワード欄遮断の E2E 検証（`tests/ibus_e2e.py`）まで完了しました。

`Dictionary::demo()` は独自の小さな試作辞書で、Web デモなどに残しています。Mozc の代用品として精度評価してはいけません。

## 採る構造

1. Linux で Mozc の辞書、候補生成、既存ユーザー辞書・履歴・確定処理を先に維持する。
2. Mozc が作った既存候補のコピーを Rust sidecar に渡す。Rust 内の入口は `Engine::submit_external(request, candidates)`。
3. 入力イベントのスレッドは、Rust／AI の応答を待たない。元の Mozc 候補を即時表示する。
4. Rust の結果は候補そのものではなく、同じ候補の順序として扱う。入力先・composition・request revision がすべて一致し、まだ未確定で、期限内なら反映を検討する。表示順だけを入れ替えず、元の候補 ID・文節境界・確定先との対応を保つ。候補選択を始めた後は順位を固定し、UI と Mozc のセッション状態を一致させる。
5. タイムアウト・停止・不正応答・モデル更新失敗では Mozc の候補と操作を維持する。

Mozc は C++ です。新規の推論・制御・学習管理は Rust とし、Mozc に必要な最小限の C++ 接続コードだけを加えるのが現実的です。C++ コード全体の Rust への移植を先行すると、Linux IME としての実用化が遅れます。

## 非同期の注意

- Mozc の通常の `RewriterInterface::Rewrite` は同期候補書換えの入口です。ここでモデルを呼んで待つ設計は避けます。
- `SupplementalModelInterface::RescoreResults` もありますが、確認した上流コードでは `DictionaryPredictor` の予測／サジェスト経路から呼ばれます。通常の複数文節変換をまとめて再順位付けできる入口と同一視しません。`converter.cc` には、複数文節変換で全文 N-best ではなく最上位の結合結果だけを渡す制約が記載されています。
- 全文候補と文節ごとの候補を区別し、通常変換を対象にする場合は候補集合の取り出し方とセッションへの反映を別途実装・検証します。既存 hook に Rust 呼び出しを追加するだけで非同期更新が完成するわけではありません。
- 返ってきた `Segments` や候補のポインターを、入力スレッドのライフタイムを超えて保持しません。
- `src/converter/segments.h`、`src/rewriter/rewriter_interface.h`、`src/session/` の既存制御を、対象 commit に固定した上で確認します。
- 現 Rust の revision は単一セッション用です。本番では入力ウィンドウ ID、composition ID、revision の組を扱います。
- sidecar の要求／応答は長さ制限付き。`jsonl` コマンドはサンプル辞書 baseline 確認用です。実 Mozc の常駐 private-pipe 接続は `pipeline` コマンドに分離しています。どちらも本番の Mozc session IPC ではありません。
- Mozc 既存 IPC は protobuf と Unix domain socket を用い、接続先の探索、同一ユーザー検査、プロトコル版本判定、セッション復旧も扱います。安定した汎用変換 API と仮定せず、まず独自機能専用の小さなブリッジを設けます。現在は親から継承した匿名パイプを用い、独立した socket は公開しません。将来 socket を用いる場合も同一ユーザーに限定し、入力内容をログに残しません。

## 辞書と履歴

- ユーザー辞書は Mozc のエクスポート TSV の読み込みを実装済み。TSV の中心は読み・表記・品詞・コメントであり、内部の候補コストや学習履歴を丸ごと運ぶ形式ではありません。本番の品詞処理・候補コスト・変換は Mozc 側に任せます。移行時には正規化・非対応品詞・不正行・重複の扱いと読み込み件数を確認します。
- 既存 Mozc の内部学習データを独自解釈して無理に読み替えません。同じ環境・対応版での互換性を確認してから Mozc 自体にプロファイルを引き継がせ、Rust 補助履歴は別ファイル・別バージョンに分離する計画です。試験中はコピーした専用プロファイルを使い、新旧の Mozc が同じプロファイルへ同時書き込みしないようにします。
- 登録辞書と予測履歴は別データです。予測履歴は暗号化ストレージ内の内部 protobuf で、暗号鍵の扱いも OS に依存します。異なる OS／マシン間で履歴ファイルだけをコピーして完全移行できるとは保証しません。
- この試作はユーザーの既存辞書／履歴を検索・収集していません。指定した TSV だけを読みます。
- 永続学習を加える前に、削除、保存期間、プライベート／機密判定、プロファイル移行、破損時フォールバックの仕様を決めます。

## Linux の実装順

1. Mozc 上流の commit とビルド手順を固定し、標準版のビルド・テストを成功させる。確認した現行公式手順は `mozc/src` で `bazelisk build package --config release_build`。IBus と Qt6 の開発パッケージ、C++ toolchain が必要で、Bazel の版はその commit の設定に合わせる。
2. IBus または Fcitx5 のうち一つに限定した隔離テストセッションを用意する。ユーザーの通常入力設定は自動で変更しない。
3. 候補コピーと Rust 側再順位付けをつなぎ、AI 無効時の挙動を標準 Mozc と比較する。
4. 入力中の文脈長制限、password/PIN/sensitive scope、学習オフの信頼できる伝播を確認する。
5. resident inference にして、開始から候補更新までの P50/P95/P99 と冷間起動、メモリー、CPU、電池への影響を測る。
6. 異なるアプリ、連打、入力先切替、取り消し、候補確定、再変換、クラッシュ／再起動で検証する。

## 配布時の注意

- Google 著作の Mozc コードは BSD-3-Clause ですが、辞書や第三者コードは別のライセンスも含みます。配布物ごとに著作権表示・ライセンスを確認し、第三者通知を同梱します。
- Mozc は Google 日本語入力の公開部分であり、システム辞書が異なります。連語・誤読訂正などの一部データはプレースホルダーです。Google 日本語入力と同じ変換品質を前提にせず、実際にビルドした OSS 版を baseline にします。
- 上流は公式 QA に基づく stable release を約束していません。依存する commit と独自パッチを固定し、更新時は入力・候補選択・確定・学習を回帰検証します。

## 出典

- Mozc upstream: https://github.com/google/mozc
- Mozc Linux build: https://github.com/google/mozc/blob/master/docs/build_mozc_for_linux.md
- Mozc licensing: https://github.com/google/mozc/blob/master/LICENSE
- Mozc / Google 日本語入力の差分: https://github.com/google/mozc/blob/master/docs/about_branding.md
- Mozc dictionary licensing: https://github.com/google/mozc/blob/master/src/data/dictionary_oss/README.txt
- Supplemental model interface: https://github.com/google/mozc/blob/master/src/engine/supplemental_model_interface.h
- Prediction rescoring: https://github.com/google/mozc/blob/master/src/prediction/dictionary_predictor.cc
- Conversion path: https://github.com/google/mozc/blob/master/src/converter/converter.cc
- Rewriter interface: https://github.com/google/mozc/blob/master/src/rewriter/rewriter_interface.h
- Unix IPC: https://github.com/google/mozc/blob/master/src/ipc/unix_ipc.cc
- IPC discovery: https://github.com/google/mozc/blob/master/src/ipc/ipc_path_manager.cc
- IPC client/version handling: https://github.com/google/mozc/blob/master/src/client/client.cc
- User dictionary import: https://github.com/google/mozc/blob/master/src/client/user_dictionary/user_dictionary_importer.cc
- User dictionary storage/export: https://github.com/google/mozc/blob/master/src/client/user_dictionary/user_dictionary_storage.cc
- User history storage: https://github.com/google/mozc/blob/master/src/prediction/user_history_storage.cc
- Data protection: https://github.com/google/mozc/blob/master/docs/design_doc/data_protection.md
- zenz prompt specification: https://github.com/azooKey/AzooKeyKanaKanjiConverter/blob/main/Docs/zenzai.md

Mozc ソースの調査基準は `c4ed4683fb400b240e81d0a3895d024e3e21325e` です。上の `master` リンクは追従して内容が変わるため、実装対象 commit で再確認してください。上記は設計の根拠であり、接続パッチが完成・テスト済みであることを意味しません。
