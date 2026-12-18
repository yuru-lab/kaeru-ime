# Windows の右クリックメニューで変換方式を切り替える

タスクバーの Kaeru アイコンを右クリックし、設定画面を開かずに変換方式を変える。
[Mac 版で選んだ項目](https://github.com/yuru-lab/kaeru-ime/pull/20#issuecomment-7776732451)に合わせ、追加する設定はライブ変換だけにする。
以下は「ひらがな」でライブ変換を有効にしたときの文字例。Windows 11 実機での表示と動作は unverified。

## A（推奨） チェックで切り替える

```text
● ひらがな (あ)
  直接入力 (A)
──────────────────
✓ ライブ変換
──────────────────
  Kaeru IME 設定...
```

「ライブ変換」を押すとチェックが外れ、通常変換に戻る。もう一度選ぶとライブ変換になる。
[現行メニュー](https://github.com/yuru-lab/kaeru-ime/blob/36cae7af7a32e8dcdcd34d74146b0c547aa04a9e/platforms/windows/kaeru-tsf/src/langbar.rs#L354-L418)に操作を 1 行追加する。
Mac 版で選んだ案と同じ操作で済む一方、チェックを外すとスペースキーで変換できることは表示から分かりにくい。

## B 変換方式を名前で選ぶ

```text
● ひらがな (あ)
  直接入力 (A)
──────────────────
  通常変換
● ライブ変換
──────────────────
  Kaeru IME 設定...
```

「通常変換」を押すと下段の印だけが移る。選択中の方式を押しても変わらない。
[設定画面](https://github.com/yuru-lab/kaeru-ime/blob/36cae7af7a32e8dcdcd34d74146b0c547aa04a9e/apps/kaeru-settings/src/main.ts#L163-L170)と同じ名前で選べる。
A より 1 行増え、上段の入力モードと下段の変換方式で選択表示を独立して扱う必要がある。

## どちらの案でも確認すること

- **設定との同期**　印は保存済みの値を示す。メニューで変更して設定の「変換方式」を開き、逆方向もメニューを開き直して確かめる。再起動後も一致し、直接入力とひらがなの選択には影響しない。
- **失敗と競合**　値が読めないときは変換方式だけを「変換方式を取得できません。設定で確認してください」と表示して無効にし、設定を開けるようにする。別の画面が先に保存したら[競合を検出](https://github.com/yuru-lab/kaeru-ime/blob/36cae7af7a32e8dcdcd34d74146b0c547aa04a9e/src/config.rs#L855-L886)して上書きしない。保存結果が不明なら成功と表示せず、開き直して保存値を確認できるようにする。
- **入力保護**　変更するのは `live_conversion_enabled` だけ。設定全体を TSF に渡さず、オンでも [Private・機密欄の制限](https://github.com/yuru-lab/kaeru-ime/blob/36cae7af7a32e8dcdcd34d74146b0c547aa04a9e/docs/models/input-privacy.md#L44-L52)を守る。
- **Windows の「オプション」**　[既存の Show](https://github.com/yuru-lab/kaeru-ime/blob/36cae7af7a32e8dcdcd34d74146b0c547aa04a9e/platforms/windows/kaeru-tsf/src/text_service.rs#L1118-L1155) とメニューは[同じ起動処理](https://github.com/yuru-lab/kaeru-ime/blob/36cae7af7a32e8dcdcd34d74146b0c547aa04a9e/platforms/windows/kaeru-tsf/src/langbar.rs#L41-L61)を呼ぶ。起動の成否は戻り値から分からない。Windows 11 の日本語キーボード一覧で Kaeru の「オプション」を押し、設定画面が開くことを実機で確認してスクリーンショットを添える。開かなければ原因を調べて修正する。
