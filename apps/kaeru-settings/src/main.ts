import "./styles.css";
import { invoke } from "@tauri-apps/api/core";

interface UserDictEntry {
  group?: string;
  reading: string;
  surface: string;
}

interface StyleRule {
  from: string;
  to: string;
  note?: string | null;
}

interface StyleProfile {
  id: string;
  name: string;
  rules: StyleRule[];
}

interface DictPackSource {
  name: string;
  url: string;
  enabled: boolean;
  entry_count: number;
  last_updated_unix: number;
}

interface Word extends UserDictEntry {
  count: number;
  last_used_unix: number;
  next: { surface: string; count: number }[];
}

interface Learning {
  version: string;
  words: Word[];
  can_import: boolean;
}

interface LocalStats {
  conversions: number;
  commits: number;
  ai_reranks: number;
  response_samples: number;
}

interface RewriterConfig {
  date_weekday: boolean;
  calc: boolean;
  number_format: boolean;
  symbols: boolean;
  unix_epoch: boolean;
  uuid: boolean;
  base_convert: boolean;
}

interface UserConfig {
  prediction_enabled: boolean;
  prediction_ai_rerank: boolean;
  prediction_debounce_ms: number;
  private_enabled: boolean;
  ai_rerank_enabled: boolean;
  active_model: string;
  cpu_threads: number;
  live_conversion_enabled: boolean;
  inline_prediction_enabled: boolean;
  zero_query_prediction_enabled: boolean;
  auto_ascii_enabled: boolean;
  show_candidates_on_second_space: boolean;
  toggle_ascii_key: boolean;
  theme: string;
  check_for_updates: boolean;
  auto_update_dicts: boolean;
  dict_packs: DictPackSource[];
  suggest_compounds: boolean;
  suggestion_limit: number;
  active_style_preset: string;
  style_profiles: StyleProfile[];
  style_rules: StyleRule[];
  max_candidates: number;
  dictionary_groups: string[];
  user_dictionary: UserDictEntry[];
  rewriters: RewriterConfig;
}

interface InstalledAssetInfo {
  name: string;
  license: string;
  detail: string;
}

interface AppState {
  version: string;
  encrypted_settings: boolean;
  plaintext: string[];
  config: UserConfig;
  stats: LocalStats;
  avg_response_ms: number;
  model_installed: boolean;
  installed_assets: InstalledAssetInfo[];
}

const pages = {
  input: ["入力と変換", "keyboard"],
  dict: ["ユーザー辞書", "book"],
  style: ["表記統一", "letter-case"],
  learning: ["学習", "clock"],
  settings: ["詳細設定", "adjustments-horizontal"],
};
type Page = keyof typeof pages;

const app = document.querySelector<HTMLElement>("#app")!;
const main = document.querySelector("main")!;
const toast = document.querySelector<HTMLElement>("#toast")!;
let state: AppState | undefined;
let page: Page = "input";
const darkMode = matchMedia("(prefers-color-scheme: dark)");
let busy = false;
let toastTimer: number;
let search = "";
let offset = 0;
let selectedGroup: string | undefined;
let generation = 0;
let learning: Learning | undefined;
let suggestions: UserDictEntry[] = [];
let loadError = "";

interface UpdateStatus {
  phase: string;
  token?: string;
  percent?: number;
  message?: string;
}

let checking = false;
let discovery: { manual: boolean; latest?: string; message?: string } | undefined;
let update: UpdateStatus | null = null;
let frozen = false;
let composing = false;
let choosingFile = false;
let refreshing = 0;
let openingRelease = false;

function esc(value: string) {
  return value.replace(/[&<>"]/g, ch => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[ch]!);
}

function notify(message: string, error = false) {
  const status = main.querySelector<HTMLElement>("dialog[open] [role=status]");
  if (status) {
    status.textContent = message;
    status.classList.toggle("error", error);
    return;
  }
  clearTimeout(toastTimer);
  toast.textContent = message;
  toast.classList.toggle("error", error);
  toastTimer = window.setTimeout(() => toast.textContent = "", error ? 6000 : 2000);
}

function toggle(label: string, name: string, checked: boolean) {
  return `<label class="setting">${label}
    <input type="checkbox" role="switch" name="${name}" ${checked ? "checked" : ""}></label>`;
}

function select(label: string, name: string, value: string | number | boolean, choices: Record<string, string>) {
  return `<label class="setting">${label}<select name="${name}">
    ${Object.entries(choices).map(([key, text]) =>
      `<option value="${esc(key)}" ${key === String(value) ? "selected" : ""}>${esc(text)}</option>`).join("")}
    </select></label>`;
}

function numberField(label: string, key: keyof UserConfig, min: number, max: number) {
  return `<label class="setting">${label}
    <input type="number" name="${key}" required min="${min}" max="${max}" value="${state!.config[key]}"></label>`;
}

function inputPage(c: UserConfig) {
  const live = c.live_conversion_enabled;
  const ai = c.ai_rerank_enabled && c.active_model !== "none";
  return `
    <div class="group">
      ${toggle("<span>Private<small>オンにすると、学習データを使わず、新しい入力からも学習しません。</small></span>", "private_enabled", c.private_enabled)}
    </div>
    <fieldset><legend>変換方式</legend>
      <div class="group">
        <label class="setting"><span>通常変換<small>スペースキーで変換</small></span>
          <input type="radio" name="live_conversion_enabled" value="false" ${!live ? "checked" : ""}></label>
        <label class="setting"><span>ライブ変換<small>入力中に自動で変換</small></span>
          <input type="radio" name="live_conversion_enabled" value="true" ${live ? "checked" : ""}></label>
      </div>
    </fieldset>
    <section><h2>候補の表示</h2>
      <div class="group">
        ${live ? '<p>スペースキーを1回押すと候補一覧が開きます。</p>' : `
          ${select("候補一覧を開くタイミング", "show_candidates_on_second_space", c.show_candidates_on_second_space,
            { false: "スペースを1回", true: "スペースを2回" })}
          ${toggle("入力を止めたら候補を表示", "prediction_enabled", c.prediction_enabled)}`}
        ${c.inline_prediction_enabled ? toggle("確定後に次の単語を予測", "zero_query_prediction_enabled", c.zero_query_prediction_enabled) : ""}
      </div>
    </section>
    <section><h2>AI変換の設定</h2><div class="group">
      ${toggle("AIで変換候補を並べ替える", "ai_rerank_enabled", ai)}
      ${ai ? `
        ${state!.model_installed
          ? `${select("優先するモデル", "active_model", c.active_model,
              { kaeru_v2_20m: "Kaeru v2（標準・重み約20MB・導入済み）" })}
            ${select("推論スレッド数", "cpu_threads", c.cpu_threads,
              { 0: "自動（推奨）", 1: "1 スレッド（省電力）", 2: "2 スレッド", 4: "4 スレッド（高速）" })}`
          : `<div class="setting"><span>Kaeru v2 モデル（未導入）<small>現在は標準辞書のみで変換しています。AI 変換を使うにはモデルパック（ダウンロード約 98 MB / 展開後 約 288 MB）を取得してください。</small></span>
              <button type="button" id="download-v2-model">モデルをダウンロード</button></div>`}
        ${numberField("変換候補の上限", "max_candidates", 4, 64)}` : ""}
    </div></section>`;
}

function textField(name: string, label: string, value = "") {
  return `<input name="${name}" aria-label="${label}" placeholder="${label}" value="${esc(value)}" required>`;
}

const unclassified = "未分類";
const chevron = '<svg viewBox="0 0 18 18" aria-hidden="true"><path d="m6 3 6 6-6 6"/></svg>';
const folder = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M2 6a2 2 0 0 1 2-2h5l3 3h8a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2Z"/><path d="M2 10h20"/></svg>';

function selectGroup(group: string) {
  selectedGroup = group;
  search = "";
  offset = 0;
}

function destination(groups: Map<string, number>) {
  return `<label>登録先の辞書<select name="group">
    ${[...groups.keys()].map(g =>
      `<option value="${esc(g)}" ${g === selectedGroup ? "selected" : ""}>${esc(g || unclassified)}</option>`).join("")}
    <option value="${unclassified}">＋ 新しい辞書</option>
  </select></label>
  <label hidden>新しい辞書名<input name="newGroup" placeholder="例　趣味" disabled required></label>`;
}

function pageHeader() {
  const title = `<h1>${pages[page][0]}</h1>`;
  if (page === "style") return `<header>${title}<button id="new-style">＋ 新しいスタイル</button></header>`;
  if (page !== "dict") return title;
  return `<header>${title}
      <details id="dictionary-menu">
        <summary aria-label="辞書のインポート・エクスポート" title="インポート・エクスポート">
          <svg width="24" height="24" fill="currentColor" aria-hidden="true"><circle cx="5" cy="12" r="2"/><circle cx="12" cy="12" r="2"/><circle cx="19" cy="12" r="2"/></svg>
        </summary>
        <div>
          <button id="import">インポート</button>
          <button id="export" ${state!.config.user_dictionary.length ? "" : "disabled"}>エクスポート</button>
        </div>
      </details>
    </header>`;
}

function entryActions(i: number, text: string) {
  return `
      <button title="編集" data-edit="${i}" aria-label="${esc(text)}を編集"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="m14 6 4 4M4 20l4.5-1L20 7.5a2.8 2.8 0 0 0-4-4L4.9 15Z"/></svg></button>
      <button title="削除" data-delete="${i}" aria-label="${esc(text)}を削除"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M3 6h18M9 6V3h6v3M5 6l1 14h12l1-14M10 10v6m4-6v6"/></svg></button>
    `;
}

function dictionaryEntries() {
  const size = 10;
  const hits: number[] = [];
  const words = state!.config.user_dictionary;
  const query = search.trim().toLowerCase();
  words.forEach(({ group = "", reading, surface }, index) => {
    if (group !== selectedGroup) return;
    if (reading.toLowerCase().includes(query) || surface.toLowerCase().includes(query)) hits.push(index);
  });
  const count = hits.length;
  const pages = Math.ceil(count / size);
  offset = Math.max(0, Math.min(offset, (pages - 1) * size));
  const end = Math.min(offset + size, count);
  const summary = count ? `${query ? "一致 " : "全"}${count}件中 ${offset + 1}〜${end}件` : "0件";
  const current = offset / size + 1;
  const numbers = pages <= 7 ? Array.from({ length: pages }, (_, i) => i + 1)
    : current <= 3 ? [1, 2, 3, 4, 0, pages]
    : current >= pages - 2 ? [1, 0, pages - 3, pages - 2, pages - 1, pages]
    : [1, 0, current - 1, current, current + 1, 0, pages];
  const tools = pages > 1 ? `<div role="group" aria-label="ページ移動">
    <button aria-label="前のページ" data-offset="${offset - size}" ${offset ? "" : "disabled"}>${chevron}</button>
    ${numbers.map(n => n ?
      `<button data-offset="${(n - 1) * size}" aria-label="${n}ページ目" ${current === n ? 'aria-current="page"' : ""}>${n}</button>`
      : '<span aria-hidden="true">…</span>').join("")}
    <button aria-label="次のページ" data-offset="${end}" ${end === count ? "disabled" : ""}>${chevron}</button>
  </div>` : "";
  const rows = hits.slice(offset, end).map(i => {
    const { reading, surface } = words[i];
    return `<tr><td>${esc(reading)}</td><td>${esc(surface)}</td><td>
      ${entryActions(i, surface)}</td></tr>`;
  }).join("");
  return `<div class="word-table"><table aria-label="登録単語"><thead><tr><th>よみ</th><th>単語</th><th>操作</th></tr></thead><tbody>${rows}</tbody></table>
    ${rows ? "" : `<p class="empty">${query ? "一致する単語がありません" : "登録した単語がここに表示されます"}</p>`}</div>
    <div class="pager"><span aria-live="polite">${summary}</span>${tools}</div>`;
}

function dictionaryGroups() {
  const groups = new Map<string, number>();
  let other = 0;
  for (const { group } of state!.config.user_dictionary) {
    if (group) groups.set(group, (groups.get(group) ?? 0) + 1);
    else other++;
  }
  for (const name of state!.config.dictionary_groups) {
    if (!groups.has(name)) groups.set(name, 0);
  }
  return groups.set("", other);
}

function transferMode(name: string, label: string, file: string, clipboard: string) {
  return `<fieldset class="transfer" aria-label="${label}">
    <label><input type="radio" name="${name}" value="file" checked><span>${file}</span></label>
    <label><input type="radio" name="${name}" value="clipboard"><span>${clipboard}</span></label>
  </fieldset>`;
}

function editWord(button: HTMLButtonElement) {
  const selected = selectedGroup ?? "";
  if (button.id === "new-group") {
    return editDialog(button, "word", "辞書を追加", `
      <label>辞書名<input name="newGroup" placeholder="例　仕事" required></label>
      <small>24文字以内。単語はあとから登録できます。</small>`, "追加");
  }
  if (button.id === "remove-group") {
    const count = dictionaryGroups().get(selected);
    if (!selected || count === undefined) return;
    return editDialog(button, "word", "辞書の削除",
      `<p>「${esc(selected)}」を削除しますか？<br>${count ? `登録されている${count}件の単語もすべて削除されます。` : "登録単語は0件です。"}<br>この操作は取り消せません。</p>`, "削除");
  }
  if (button.id === "export") {
    const count = dictionaryGroups().get(selected);
    return editDialog(button, "word", "単語をエクスポート", `
      <label>対象<select name="scope" required>
        <option value="${count ? "current" : ""}" ${count ? "" : "disabled selected"}>${esc(selected || unclassified)}（${count}件）</option>
        <option value="all">すべての辞書（${state!.config.user_dictionary.length}件）</option>
      </select></label>
      ${transferMode("output", "出力先", "TSVファイル", "クリップボード")}
      <small>よみ・単語・品詞を平文で出力します。辞書名は除きます。</small>`, "保存先を選択");
  }
  if (button.id === "import") {
    return editDialog(button, "word", "単語をインポート", `
      ${destination(dictionaryGroups())}
      ${transferMode("source", "入力方法", "ファイル", "貼り付け")}
      <label>ファイルを選択（TSV・CSV）<input type="file" accept=".txt,.tsv,.csv"></label>
      <label hidden>よみと単語をタブかカンマで区切って貼り付け
        <textarea rows="3" name="tsv" placeholder="かいぎ,定例会議" disabled></textarea></label>
      <small>よみと単語が同じ行はスキップします。</small>`, "インポート");
  }
  const { edit, delete: remove } = button.dataset;
  const index = edit ?? remove;
  const item = index === undefined ? undefined : state!.config.user_dictionary[Number(index)];
  const title = remove ? "単語の削除" : edit ? "単語の編集" : "単語の登録";
  const fields = remove ? `<p>「${esc(item!.surface)}」を「${esc(item!.group || unclassified)}」から削除しますか？</p>`
    : `<label>単語<input name="surface" placeholder="例　締切日" value="${esc(item?.surface ?? "")}" required></label>
      <label>よみ<input name="reading" placeholder="例　しめきり" value="${esc(item?.reading ?? "")}" required></label>
      ${destination(dictionaryGroups())}`;
  editDialog(button, "word", title, fields, remove ? "削除" : edit ? "保存" : "登録");
}

function editDialog(button: HTMLButtonElement, id: string, title: string, body: string, action: string) {
  const menu = button.closest("details");
  if (menu) menu.open = false;
  // The previous dialog's close event can arrive after the next editor opens.
  main.querySelector("dialog:not([open])")?.remove();
  const dialog = document.createElement("dialog");
  dialog.id = id + "-dialog";
  dialog.className = "editor";
  dialog.setAttribute("aria-labelledby", "editor-title");
  dialog.innerHTML = `<form id="${id}" autocomplete="off">
    <div><h2 id="editor-title">${title}</h2><button type="button" aria-label="閉じる"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="m6 6 12 12M18 6 6 18"/></svg></button></div>
    ${body}
    <span role="status"></span>
    <div><button type="button" id="cancel-${id}">キャンセル</button>
      <button type="submit" class="${action === "削除" ? "danger" : "primary"}">${action}</button></div>
    </form>`;
  main.append(dialog);
  const form = dialog.querySelector("form")!;
  Object.assign(form.dataset, button.dataset);
  form.dataset.action = button.id;
  const file = form.querySelector<HTMLInputElement>("input[type=file]");
  if (file) file.onclick = () => {
    choosingFile = true;
    file.oncancel = file.onchange = () => { choosingFile = false };
  };
  dialog.onclose = () => {
    if (!dialog.isConnected) return;
    dialog.remove();
    (menu?.querySelector("summary") ?? button).focus({ preventScroll: true });
  };
  form.querySelector<HTMLElement>("input:not(:disabled), select, textarea, [id^=cancel-]")!.autofocus = true;
  dialog.showModal();
}

function dictionaryPage(s: AppState) {
  const c = s.config;
  const groups = dictionaryGroups();
  if (selectedGroup === undefined || !groups.has(selectedGroup)) selectGroup(groups.keys().next().value ?? "");
  const hint = `「${esc(selectedGroup || unclassified)}」のよみ・単語を検索`;
  return `<div id="dictionary">
    <div class="dictionary-tools">
      <label class="word-tools"><svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="10" cy="10" r="6.75"/><path d="M15 15l6 6"/></svg>
        <input type="search" autocomplete="off" autocorrect="off" spellcheck="false" placeholder="${hint}" aria-label="${hint}" value="${esc(search)}">
      </label>
      <button class="primary" id="new-word"><span aria-hidden="true">＋</span> 単語を登録</button>
    </div>
    <div class="dictionary-list">
      <div class="books" role="group" aria-label="辞書を選択">
        <div>辞書</div>
        <div class="book-list">
          ${[...groups].map(([group, count]) => `<button data-group="${esc(group)}" ${group === selectedGroup ? 'aria-current="true"' : ""}>
            ${folder}<span>${esc(group || unclassified)}</span><small>${count}</small></button>`).join("")}
        </div>
        <div class="book-actions">
          <button id="new-group" title="辞書を追加" aria-label="辞書を追加">＋</button>
          <button id="remove-group" title="辞書を削除" aria-label="辞書を削除"
            ${selectedGroup ? "" : "disabled"}>−</button>
        </div>
      </div>
      <div id="entries">${dictionaryEntries()}</div>
    </div>
    </div>
    ${loadError}
    ${suggestions.length ? `<section><h2>登録候補</h2><div class="group">
      ${suggestions.map((item, i) => `
        <form data-suggestion="${i}">
          ${textField("reading", "よみ", item.reading)}${textField("surface", "表記", item.surface)}
          ${destination(groups)}
          <button class="primary">登録</button><button type="button" data-dismiss="${i}">見送る</button>
        </form>`).join("")}</div></section>` : ""}
    <section><h2>辞書の管理</h2><div class="group">
      ${toggle("単語の登録を提案", "suggest_compounds", c.suggest_compounds)}
      ${c.suggest_compounds ? numberField("登録候補の上限", "suggestion_limit", 1, 50) : ""}
    </div></section>
    <section><h2>オンライン辞書</h2><div class="group">
      <form id="pack">
        ${textField("name", "辞書名")}
        <input type="url" name="url" placeholder="https://…" aria-label="辞書のURL" required>
        <button class="primary">追加</button>
      </form>
      ${c.dict_packs.map((pack, i) => `
        <div class="tools">
          <label class="pack"><input type="checkbox" role="switch" data-pack="${i}" ${pack.enabled ? "checked" : ""}>
            <span>${esc(pack.name)}（${pack.entry_count} 語）<small>${esc(pack.url)}</small></span></label>
          <button data-update="${i}">更新</button><button class="danger" data-remove="${i}">削除</button>
        </div>`).join("")}
      ${c.dict_packs.length ? toggle("設定画面を開いたときに自動更新", "auto_update_dicts", c.auto_update_dicts) : ""}
      ${c.dict_packs.filter(pack => pack.enabled).length > 1 ? '<button id="updateAll">有効な辞書をすべて更新</button>' : ""}
    </div></section>
    ${s.installed_assets.length ? `<section><h2>標準辞書とライセンス</h2><div class="group">
      ${s.installed_assets.map(a => `<div class="setting"><span>${esc(a.name)}<small>${esc(a.license)}</small></span>
        <small>${esc(a.detail)}</small></div>`).join("")}
    </div></section>` : ""}`;
}

function learningList() {
  return `<section class="group list"><input type="search" autocomplete="off" autocorrect="off" spellcheck="false" placeholder="よみ・表記で検索" aria-label="学習した単語を検索" value="${esc(search)}">
    <div id="entries">${entries()}</div></section>`;
}

function entries() {
  const items = learning!.words;
  const results = items.map((item, index) => ({ item, index }))
    .filter(({ item }) => item.reading.includes(search) || item.surface.includes(search));
  const size = 10;
  const total = results.length;
  if (!total) return `<p class="empty">${search ? "一致する単語がありません" : "学習した単語はまだありません"}</p>`;
  offset = Math.min(offset, Math.floor((total - 1) / size) * size);
  return `<table><thead><tr><th>よみ</th><th>表記</th><th>使用回数</th><th>最終使用</th><th>${total} 件</th></tr></thead>
    <tbody>${results.slice(offset, offset + size).map(({ item, index }) => `
      <tr><td>${esc(item.reading)}</td>${wordCells(item)}
      <td><button class="danger" data-delete="${index}" aria-label="${esc(item.surface)}を削除">削除</button></td></tr>`).join("")}</tbody>
    </table>${total > size ? `<div class="pager">
      <button data-offset="${offset - size}" ${!offset ? "disabled" : ""}>前へ</button>
      ${offset + 1}〜${Math.min(offset + size, total)} / ${total}
      <button data-offset="${offset + size}" ${offset + size >= total ? "disabled" : ""}>次へ</button></div>` : ""}`;
}

const dateFormat = new Intl.DateTimeFormat("ja-JP", { dateStyle: "medium", timeStyle: "short" });

function wordCells(item: Word) {
  const surface = esc(item.surface);
  const last = new Date(item.last_used_unix * 1000);
  const when = item.last_used_unix && Number.isFinite(last.getTime()) ? dateFormat.format(last) : "不明";
  return `<td>${item.next.length ? `<details><summary>${surface}</summary>
    ${item.next.map(n => `<small>次の語　${esc(n.surface)}（${n.count}回）</small>`).join("")}</details>` : surface}</td>
    <td>${item.count}回</td><td>${when}</td>`;
}

function learningPage(c: UserConfig) {
  if (c.private_enabled) return "<p>Private がオンのため、学習データを表示しません。</p>";
  if (!learning) return loadError || "<p>読み込み中…</p>";
  return `
    <p>よく使う単語とそのつながりを、この端末での変換や予測に使います。</p>
    ${learning.can_import ? '<div class="tools"><button id="preview">旧版からの移行内容を確認</button></div>' : ""}
    ${learningList()}
    <section><div class="group"><div class="setting"><span>学習のリセット</span>
      <button id="reset-learning" class="danger" ${learning.words.length ? "" : "disabled"}>すべてリセット</button>
    </div></div></section>`;
}

function ask(question: string, impact: string, action: string, style: "primary" | "danger", accept: () => void) {
  const dialog = document.createElement("dialog");
  dialog.setAttribute("aria-labelledby", "question");
  dialog.setAttribute("aria-describedby", "impact");
  dialog.innerHTML = `<h2 id="question">${esc(question)}</h2><p id="impact">${esc(impact)}</p>
    <form method="dialog"><button autofocus>キャンセル</button>
      <button value="yes" class="${style}">${action}</button></form>`;
  document.body.append(dialog);
  dialog.onclose = () => {
    dialog.remove();
    if (dialog.returnValue === "yes") accept();
  };
  dialog.showModal();
}

function confirmLearning(command: "delete_word" | "reset_learning" | "import_legacy", args: Record<string, unknown>,
                         question: string, impact: string, action: string) {
  const view = learning;
  ask(question, impact, action, command === "import_legacy" ? "primary" : "danger", () => {
    if (!view || view !== learning) return;
    void run(async () => {
      try {
        await invoke(command, args);
      } catch (error) {
        if (learning === view) notify(`操作は未完了です。一覧を確認して再試行してください。 ${error}`, true);
      }
      if (learning === view) {
        clearPersonal();
        render();
      }
    });
  });
}

type Store = "settings" | "learning";
const recreated = {
  settings: "以前の設定を読めないため、初期設定に戻しました",
  learning: "以前の学習を読めないため、作り直しました",
};

/** Explains a failed load, or returns nothing after replacing a store whose key is lost for good. */
async function explain(store: Store, error: unknown) {
  let damage = await invoke<"lost" | "unreadable" | null>("vault_damage", { store }).catch(() => null);
  if (damage === "lost") {
    try {
      await invoke("recreate", { store, expected: damage });
      return;
    } catch (failure) {
      error = failure;
      damage = null;
    }
  }
  const name = store === "settings" ? "設定" : "学習";
  const [reason, action] = damage
    ? [`保存した${name}が壊れているか、鍵と一致しません。バックアップがなければ、作り直せます。${
       navigator.userAgent.includes("Windows") ? "Windows のパスワードを再設定した場合は、元のパスワードに戻すと直ることがあります。" : ""}`,
       `<button id="recreate" class="danger">${name}を作り直す</button>`]
    : [esc(String(error)), ""];
  return `<div class="group" role="alert"><p>${name}を読み込めません。${reason}</p>
    <div class="tools"><button id="retry">再試行</button>${action}</div></div>`;
}

function confirmRecreate(store: Store, accept: () => void) {
  if (store === "learning") {
    return ask("学習を作り直しますか？",
      "これまでの学習は消え、元に戻せません。ユーザー辞書と設定は残ります。", "作り直す", "danger", accept);
  }
  ask("設定を作り直しますか？",
    "ユーザー辞書や校閲ルールを含むすべての設定が消え、元に戻せません。",
    "作り直す", "danger", accept);
}

async function manageLearning(button: HTMLButtonElement) {
  if (!learning) return;
  const { words, version } = learning;
  if (button.id === "preview") {
    const view = learning;
    const preview = await invoke<[number, number, number, string] | null>("preview_import");
    if (view !== learning) return;
    await refresh();
    if (view !== learning) return;
    if (!preview) return notify("移行元が変わりました。学習を開き直して再試行してください。", true);
    const [kept, excluded, links, fingerprint] = preview;
    return confirmLearning("import_legacy", { fingerprint }, "旧版の履歴を移行しますか？",
      `重複をまとめた ${kept} 語と、つながり ${links} 件を移行します。使用回数がない行、単語として確認できない行や機密情報の疑いがある行は除外します（${excluded} 件）。旧版の平文ファイルは削除しません。`, "移行する");
  }
  const impact = "関連する登録提案も消えます。ユーザー辞書は残ります。この操作は取り消せません。";
  if (button.id === "reset-learning" && words.length) {
    return confirmLearning("reset_learning", { version }, "学習をすべてリセットしますか？",
      "検索条件にかかわらず、すべての単語とつながりを削除します。" + impact, "すべてリセット");
  }
  const word = words[Number(button.dataset.delete)];
  if (!word) return;
  const { reading, surface } = word;
  confirmLearning("delete_word", { version, reading, surface }, `「${surface}」（${reading}）を削除しますか？`,
    "この単語と前後のつながりを削除します。" + impact, "削除");
}

function profile(c: UserConfig) {
  return c.style_profiles.find(p => p.id === c.active_style_preset);
}

function stylePage(c: UserConfig) {
  const active = profile(c);
  return `
    <div class="group" id="styles">
      <div class="tools">
        ${select("文章スタイル", "active_style_preset", c.active_style_preset,
          { none: "オフ", ...Object.fromEntries(c.style_profiles.map(p => [p.id, p.name])) })}
        <button id="rename-style" ${active ? "" : "disabled"}>名前を変更</button>
        <button id="removeStyle" class="danger" ${active ? "" : "disabled"}>削除</button>
      </div>
    </div>
    ${c.private_enabled ? "<p>Private がオンのため、表記統一は一時停止中です。</p>" : ""}
    ${c.style_rules.length ? "<p>スタイルに関係なく、個別の表記ルールが優先されます。</p>" : ""}
    ${active ? `<section id="rules">
      <div class="tools"><h2>表記ルール（${active.rules.length}件）</h2>
        <button id="new-rule" class="primary">＋ ルールを追加</button></div>
      ${active.rules.length ? `<div class="word-table"><table aria-label="表記ルール">
        <thead><tr><th>変換前</th><th>変換後</th><th>メモ</th><th>操作</th></tr></thead>
        <tbody>${active.rules.map((r, i) => `<tr><td>${esc(r.from)}</td><td>${esc(r.to)}</td>
          <td>${esc(r.note ?? "")}</td><td>${entryActions(i, r.from)}</td></tr>`).join("")}</tbody></table></div>`
        : '<p class="empty">「ルールを追加」から変換前と変換後の表記を登録してください。</p>'}
    </section>` : "<p>文章スタイルを選ぶと、表記ルールが表示されます。</p>"}`;
}

function editStyle(button: HTMLButtonElement) {
  const active = profile(state!.config);
  const { edit, delete: deleteRule } = button.dataset;
  if (button.id === "new-style" || button.id === "rename-style") {
    const create = button.id === "new-style";
    return editDialog(button, create ? "create" : "rename", create ? "新しいスタイル" : "スタイル名の変更",
      `<label>スタイル名<input name="name" required placeholder="例　ブログ" value="${create ? "" : esc(active!.name)}"></label>`,
      create ? "作成して使用" : "保存");
  }
  if (!active) return;
  if (button.id === "removeStyle") {
    return editDialog(button, "remove-style", "スタイルの削除",
      `<p>「${esc(active.name)}」とすべてのルールを削除しますか？</p>`, "削除");
  }
  const rule = active.rules[Number(edit ?? deleteRule)];
  if (deleteRule !== undefined) {
    return editDialog(button, "remove-rule", "ルールの削除",
      `<p>「${esc(rule.from)} → ${esc(rule.to)}」を削除しますか？</p>`, "削除");
  }
  if (button.id === "new-rule" || edit !== undefined) {
    editDialog(button, "rule", rule ? "ルールの編集" : "ルールの追加", `
      <label>変換前<input name="from" required placeholder="例　サーバ" value="${esc(rule?.from ?? "")}"></label>
      <label>変換後<input name="to" required placeholder="例　サーバー" value="${esc(rule?.to ?? "")}"></label>
      <label>メモ（任意）<input name="note" placeholder="例　長音を付ける" value="${esc(rule?.note ?? "")}"></label>`,
      rule ? "保存" : "追加");
  }
}

function settingsPage(s: AppState) {
  const c = s.config;
  const plugins = {
    date_weekday: "日付・曜日", calc: "計算・税・割引", number_format: "数値・和暦",
    symbols: "記号・絵文字", unix_epoch: "UNIX時刻", uuid: "UUID生成", base_convert: "2進数・16進数",
  };
  return `
    <div class="group">
      <div class="setting">
        <span><strong>Kaeru IME</strong><small>バージョン ${esc(s.version)}</small></span>
        <small id="checkResult" role="status"></small>
        <button id="checkUpdates">更新を確認</button>
      </div>
      ${toggle("起動時に自動で更新を確認", "check_for_updates", c.check_for_updates)}
    </div>
    <div class="group">
      ${select("テーマ", "theme", c.theme, { system: "システムに合わせる", light: "ライト", dark: "ダーク" })}
    </div>
    <div class="group">
      ${toggle("半角／全角キーでかな・英数を切り替え", "toggle_ascii_key", c.toggle_ascii_key)}
      ${toggle("大文字やURLの入力時に英数に切り替え", "auto_ascii_enabled", c.auto_ascii_enabled)}
      ${!c.live_conversion_enabled && c.prediction_enabled
        ? numberField("予測候補の待ち時間（ミリ秒）", "prediction_debounce_ms", 60, 1500) : ""}
    </div>
    <section id="plugins"><h2>便利な変換</h2><div class="group">
      ${(Object.keys(plugins) as (keyof RewriterConfig)[]).map(key =>
        toggle(plugins[key], key, c.rewriters[key])).join("")}
    </div></section>
    <section><h2>個人データの保護</h2><div class="group">
      <p>${s.encrypted_settings ? "設定は暗号化されています。" : "設定は次の保存時に暗号化されます。"}学習データは暗号化して保存します。</p>
      ${s.plaintext.length ? `<p>旧版の平文ファイルが残っています。自動で削除しません。<br>${s.plaintext.map(esc).join("、")}</p>` : ""}
    </div></section>
    <section><h2>この端末の統計</h2><div class="group">
      <p>変換 ${s.stats.conversions} 回　確定 ${s.stats.commits} 回　AI変換 ${s.stats.ai_reranks} 回</p>
      ${s.stats.response_samples ? `<p>平均応答時間 ${s.avg_response_ms.toFixed(1)} ms</p>` : ""}
      <div class="tools"><button class="danger" id="reset">統計をリセット</button></div>
    </div></section>`;
}

function applyTheme() {
  if (!state) return;
  const theme = state.config.theme;
  document.documentElement.dataset.theme = theme === "system" ? (darkMode.matches ? "dark" : "light") : theme;
}

function render(navigate = false) {
  if (!state) return;
  const current = state;
  const c = current.config;
  if (c.private_enabled && (learning || suggestions.length)) clearPersonal();
  applyTheme();
  const focus = document.activeElement;
  const position = navigate ? 0 : main.scrollTop;
  const content = {
    input: () => inputPage(c),
    dict: () => dictionaryPage(current),
    style: () => stylePage(c),
    learning: () => learningPage(c),
    settings: () => settingsPage(current),
  };
  main.innerHTML = `${pageHeader()}
    <div id="update" role="status" aria-atomic="true"></div>${content[page]()}`;
  renderUpdate();
  if (page === "dict") main.querySelector("[data-group][aria-current]")?.scrollIntoView({ block: "nearest" });
  main.scrollTop = position;
  if (!navigate && (focus instanceof HTMLInputElement || focus instanceof HTMLSelectElement) && focus.name) {
    const selected = focus.type === "radio" ? ":checked" : "";
    const target = main.querySelector<HTMLElement>(`[name="${focus.name}"]${selected}`)
      ?? main.querySelector<HTMLElement>("[name=live_conversion_enabled]:checked");
    target?.focus({ preventScroll: true });
  }
  for (const button of app.querySelectorAll<HTMLButtonElement>("nav button")) {
    button.setAttribute("aria-current", button.value === page ? "page" : "false");
  }
}

function clearPersonal() {
  generation++;
  document.querySelector("dialog")?.remove();
  learning = undefined;
  suggestions = [];
  loadError = "";
  offset = 0;
  search = "";
  selectedGroup = undefined;
}

function showPage(next: Page) {
  clearPersonal();
  page = next;
  render(true);
  if (page !== "input") void refresh();
}

function hasDraft() {
  return composing || [...main.querySelectorAll<HTMLSelectElement>("form select")]
    .some(el => el.selectedIndex !== Math.max(0, [...el.options].findIndex(o => o.defaultSelected))) ||
    [...main.querySelectorAll<HTMLInputElement | HTMLTextAreaElement>("form input, form textarea, input[type=number]")]
    .some(el => el.validity.badInput || el.value !== el.defaultValue);
}

function editing(fresh: UserConfig) {
  if (page === "input" && fresh.live_conversion_enabled !== state?.config.live_conversion_enabled) {
    // Only a number field can have an unfinished edit on this page.
    const number = main.querySelector<HTMLInputElement>("input[type=number]:focus");
    return number && (number.validity.badInput || number.value !== number.defaultValue);
  }
  return main.querySelector("#dictionary-menu[open], dialog[open], form:focus-within, input:focus, select:focus") || hasDraft();
}

function editingDictionary() {
  return page === "dict" && (main.querySelector("#word, #dictionary-menu[open]") || hasDraft());
}

async function refresh() {
  if (!state || frozen || document.hidden) return;
  refreshing++;
  let request = ++generation;
  let gotState = false;
  try {
    const fresh = await invoke<AppState>("get_state");
    if (request !== generation) return;
    const privacyChanged = fresh.config.private_enabled !== state.config.private_enabled;
    gotState = true;
    if (privacyChanged) {
      clearPersonal();
      request = generation;
    }
    if (privacyChanged || (!busy && !editing(fresh.config) && JSON.stringify(fresh) !== JSON.stringify(state))) {
      state = fresh;
      render();
    }
    if (busy || state.config.private_enabled || document.hidden) return;
    if (page === "learning") {
      const result = await invoke<Learning>("load_learning");
      if (request !== generation || (learning?.version === result.version && learning.can_import === result.can_import)) return;
      document.querySelector("dialog")?.remove();
      if (learning?.can_import === result.can_import && document.activeElement?.matches("input[type=search]")) {
        learning = result;
        document.getElementById("entries")!.innerHTML = entries();
        main.querySelector<HTMLButtonElement>("#reset-learning")!.disabled = !result.words.length;
        return;
      }
      learning = result;
    } else if (page === "dict") {
      if (editingDictionary()) return;
      const result = await invoke<UserDictEntry[]>("get_suggestions");
      if (request !== generation || editingDictionary() || (JSON.stringify(suggestions) === JSON.stringify(result) && !loadError)) return;
      suggestions = result;
    } else return;
    loadError = "";
    render();
  } catch (error) {
    if (request !== generation) return;
    if (!gotState) return lockSettings(error);
    if (editingDictionary()) return;
    const personal = page === "learning" || page === "dict";
    const message = personal ? await explain("learning", error) : "";
    if (editingDictionary()) return;
    if (message === undefined) {
      notify(recreated.learning);
      if (request === generation) showPage(page);
      return;
    }
    if (request !== generation) return;
    // The periodic retry must not close an open confirmation.
    if (message && message === loadError) return;
    clearPersonal();
    loadError = message;
    if (personal) render();
    else notify(String(error), true);
  } finally {
    refreshing--;
  }
}

async function updateState(command: string, args?: Record<string, unknown>) {
  const previous = state;
  const result = await invoke<AppState>(command, args);
  if (!state || state !== previous) return false;
  generation++;
  state = result;
  render();
  return true;
}

async function save(config: UserConfig, message?: string) {
  if (!state) return;
  const updated = await updateState("save_config", { config, previous: state.config });
  if (updated && message) notify(message);
}

async function change(control: HTMLInputElement | HTMLSelectElement) {
  if (!state) return;
  const c = structuredClone(state.config);
  const key = control.name;
  const value = control.value;
  if (control instanceof HTMLInputElement && control.type === "checkbox") {
    if (control.dataset.pack !== undefined) {
      c.dict_packs[Number(control.dataset.pack)].enabled = control.checked;
    } else if (control.closest("#plugins")) {
      c.rewriters[key as keyof RewriterConfig] = control.checked;
    } else {
      Object.assign(c, { [key]: control.checked });
      if (key === "ai_rerank_enabled") {
        c.prediction_ai_rerank = control.checked;
        if (control.checked && c.active_model === "none") c.active_model = "kaeru_v2_20m";
      }
    }
  } else if (control.type === "number") {
    if (!control.checkValidity()) {
      notify(control.validationMessage, true);
      control.value = String(c[key as keyof UserConfig]);
      return;
    }
    if (key === "suggestion_limit" && Number(value) < suggestions.length &&
        !confirm("上限を超えた登録候補は表示されなくなります。変更しますか？")) {
      control.value = String(c.suggestion_limit);
      return;
    }
    Object.assign(c, { [key]: Number(value) });
  } else if (key === "show_candidates_on_second_space" || key === "live_conversion_enabled") {
    c[key] = value === "true";
  } else if (key === "cpu_threads") {
    c.cpu_threads = Number(value);
  } else if (key === "active_style_preset" || key === "theme" || key === "active_model") {
    c[key] = value;
  } else return;
  await save(c);
}

async function submitWord(form: HTMLFormElement, data: FormData, reading: string, surface: string) {
  const previous = state!.config;
  const view = document.getElementById("dictionary")!;
  const { action, edit, delete: remove, suggestion } = form.dataset;
  if (action === "export") {
    const group = data.get("scope") === "all" ? null : selectedGroup;
    const copy = data.get("output") === "clipboard";
    if (copy) {
      const tsv = await invoke<string>("export_tsv", { group, previous });
      if (!form.isConnected || state?.config !== previous) return;
      await navigator.clipboard.writeText(tsv);
    } else if (!await invoke<boolean>("save_tsv", { group, previous })) return;
    if (!form.isConnected) return;
    form.closest("dialog")!.close();
    notify(copy ? "単語をコピーしました" : "TSVファイルを保存しました");
    return;
  }
  let group = String(data.get("group") ?? "");
  if (data.has("newGroup")) {
    group = String(data.get("newGroup") ?? "").trim();
    if (!group || [...group].length > 24 || /\p{Cc}/u.test(group)) {
      return notify("辞書名は制御文字を除き、1〜24文字で入力してください。", true);
    }
    if (group === unclassified || dictionaryGroups().has(group)) {
      return notify("同じ名前の辞書があります。既存の辞書を選んでください。", true);
    }
  }
  let message = "単語を登録しました";
  let result: AppState;
  try {
    if (action === "new-group" || action === "remove-group") {
      const config = structuredClone(previous);
      if (action === "new-group") {
        config.dictionary_groups.push(group);
        message = "辞書を追加しました";
      } else {
        if (!selectedGroup) return;
        config.dictionary_groups = config.dictionary_groups.filter(name => name !== selectedGroup);
        config.user_dictionary = config.user_dictionary.filter(word => word.group !== selectedGroup);
        form.closest("dialog")!.close();
        message = "辞書を削除しました";
      }
      result = await invoke<AppState>("save_config", { config, previous });
    } else if (action === "import") {
      const file = form.querySelector<HTMLInputElement>("input[type=file]")!;
      const tsv = file.disabled ? String(data.get("tsv")) : await file.files?.[0]?.text();
      if (!tsv?.trim()) return notify(file.disabled ? "単語を貼り付けてください。" : "単語の入ったファイルを選択してください。", true);
      if (!form.isConnected || !form.closest("dialog[open]") || state?.config !== previous) return;
      const added = await invoke<number>("import_tsv", { tsv, group, previous });
      message = added ? `${added} 語を読み込みました` : "追加は0件です。重複とよみ・表記の区切りを確認してください。";
      result = await invoke<AppState>("get_state");
    } else {
      if (!remove) {
        if (!reading || !surface) return notify("よみと表記を入力してください", true);
        if (previous.user_dictionary.some((e, i) => i !== Number(edit) && e.reading === reading && e.surface === surface)) {
          return notify("すでに登録されている単語です", true);
        }
      }
      if (suggestion !== undefined) {
        const original = suggestions[Number(suggestion)];
        result = await invoke<AppState>("approve_suggestion", { original, reading, surface, group, previous });
      } else {
        const config = structuredClone(previous);
        if (remove) {
          config.user_dictionary.splice(Number(remove), 1);
          message = "単語を削除しました";
        } else if (edit) {
          Object.assign(config.user_dictionary[Number(edit)], { reading, surface, group });
          message = "変更を保存しました";
        } else config.user_dictionary.unshift({ reading, surface, group });
        result = await invoke<AppState>("save_config", { config, previous });
      }
    }
  } catch (error) {
    if (!view.isConnected || state?.config !== previous) return;
    try {
      if (!await updateState("get_state")) return;
      notify(`保存結果を一覧で確認してから再試行してください。 ${error}`, true);
    } catch (reloadError) {
      await lockSettings(reloadError);
    }
    return;
  }
  if (!view.isConnected || state?.config !== previous) return;
  if (action === "new-group") selectGroup(group);
  else if (action !== "remove-group" && !remove && (!edit || selectedGroup !== group)
      && result.config.user_dictionary.some(w => (w.group ?? "") === group)) selectGroup(group);
  generation++;
  state = result;
  render();
  main.querySelector<HTMLInputElement>("input[type=search]")!.focus({ preventScroll: true });
  notify(message);
}

async function submit(form: HTMLFormElement) {
  if (!state || !form.isConnected) return;
  const data = new FormData(form);
  const field = (name: string) => String(data.get(name) ?? "").trim();
  if (form.dataset.suggestion !== undefined || form.id === "word") {
    return submitWord(form, data, field("reading"), field("surface"));
  }
  const c = structuredClone(state.config);
  const name = field("name");
  const active = profile(c);
  if (form.id === "pack") {
    const url = field("url");
    if (!name || !url.startsWith("https://")) return notify("辞書名と https:// のURLを入力してください", true);
    c.dict_packs.push({ name, url, enabled: true, entry_count: 0, last_updated_unix: 0 });
    return save(c, "追加しました。「更新」で辞書を取得できます");
  }
  if (form.id === "remove-style" && active) {
    c.style_profiles.splice(c.style_profiles.indexOf(active), 1);
    c.active_style_preset = "none";
  } else if (form.id === "remove-rule" && active) {
    active.rules.splice(Number(form.dataset.delete), 1);
  } else if (form.id === "rule" && active) {
    const from = field("from"), to = field("to"), note = field("note") || null;
    if (!from || !to || from === to) return notify("変換前と変換後に異なる表記を入力してください", true);
    const index = Number(form.dataset.edit ?? -1);
    if (active.rules.some((r, i) => i !== index && r.from === from)) {
      return notify("同じ変換前のルールがあります。一覧から既存のルールを編集してください。", true);
    }
    if (index === -1) active.rules.unshift({ from, to, note });
    else active.rules[index] = { from, to, note };
  } else if (!name) {
    return notify("スタイル名を入力してください", true);
  } else if (form.id === "create") {
    c.active_style_preset = `custom_${Date.now()}`;
    c.style_profiles.push({ id: c.active_style_preset, name, rules: [] });
  } else if (form.id === "rename" && active) {
    active.name = name;
  }
  await save(c);
  if (page !== "style") return;
  let target = "[name=active_style_preset]";
  if (form.id === "rule" || form.id === "create") target = "#new-rule";
  if (form.dataset.edit !== undefined) target = `[data-edit="${form.dataset.edit}"]`;
  main.querySelector<HTMLElement>(target)?.focus({ preventScroll: true });
}

async function click(button: HTMLButtonElement) {
  if (!state) return;
  const d = button.dataset;
  const id = button.id;
  if (d.offset !== undefined) {
    offset = Number(d.offset);
    if (page === "dict") {
      document.getElementById("entries")!.innerHTML = dictionaryEntries();
      return main.querySelector<HTMLButtonElement>(".pager [aria-current]")?.focus({ preventScroll: true });
    }
    render();
    return main.querySelector("table")?.scrollIntoView({ block: "start" });
  }
  if (id === "retry") return showPage(page);
  if (id === "download-v2-model") {
    button.disabled = true;
    button.textContent = "ダウンロード中…";
    try {
      const updated = await updateState("download_v2_model");
      if (updated) notify("Kaeru v2 モデルを導入し、変換エンジンを再起動しました");
    } finally {
      if (button.isConnected) {
        button.disabled = false;
        button.textContent = "モデルをダウンロード";
      }
    }
    return;
  }
  if (id === "recreate") {
    return confirmRecreate("learning", () => void run(async () => {
      await invoke("recreate", { store: "learning", expected: "unreadable" });
      showPage(page);
      notify(recreated.learning);
    }));
  }
  if (page === "learning") return manageLearning(button);
  if (page === "dict") {
    if (["new-word", "new-group", "remove-group", "import", "export"].includes(id) || d.edit || d.delete) return editWord(button);
    if (d.group !== undefined) {
      if (selectedGroup === d.group) return;
      selectGroup(d.group);
      render();
      return main.querySelector<HTMLButtonElement>("[data-group][aria-current]")!.focus({ preventScroll: true });
    }
  }
  if (page === "style") return editStyle(button);
  if (d.remove !== undefined) {
    if (!confirm("このオンライン辞書を削除しますか？")) return;
    const c = structuredClone(state.config);
    c.dict_packs.splice(Number(d.remove), 1);
    return save(c);
  }
  if (id === "reset") {
    if (!confirm("この端末の統計をリセットしますか？")) return;
    await updateState("reset_stats");
  } else if (d.dismiss !== undefined) {
    await updateState("dismiss_suggestion", { original: suggestions[Number(d.dismiss)] });
  } else if (id === "updateAll" || d.update !== undefined) {
    notify("辞書を更新しています…");
    const updated = id === "updateAll" ? await updateState("update_all_dict_packs")
      : await updateState("update_dict_pack", { index: Number(d.update) });
    if (updated) notify("辞書を更新しました");
  }
}

async function run(action: () => Promise<void>, restore = false) {
  if (frozen) return;
  if (busy) {
    if (restore) render();
    return notify("処理中です。完了後にもう一度お試しください");
  }
  generation++;
  busy = true;
  let failed = false;
  try {
    await action();
  } catch (error) {
    failed = true;
    if (state) notify(String(error), true);
    if (restore) render();
  } finally {
    busy = false;
    if (failed || !loadError && (page === "dict" || (page === "learning" && !learning))) void refresh();
  }
}

function dismissDictionaryMenu(event: Event) {
  const menu = main.querySelector<HTMLDetailsElement>("#dictionary-menu[open]");
  if (menu && !menu.contains(event.target as Node)) menu.open = false;
}
document.addEventListener("click", dismissDictionaryMenu);
document.addEventListener("focusin", dismissDictionaryMenu);
document.addEventListener("keydown", ({ key }) => {
  if (key !== "Escape") return;
  const menu = main.querySelector<HTMLDetailsElement>("#dictionary-menu[open]");
  if (menu) {
    menu.open = false;
    menu.querySelector("summary")!.focus();
  }
});

app.addEventListener("click", event => {
  const button = (event.target as Element).closest("button");
  if (!state || !button?.isConnected || (button.form && button.type === "submit")) return;
  const dialog = button.closest("dialog");
  if (dialog) return dialog.close();
  if (button.id === "releases") return void openReleasePage();
  if (frozen) return;
  if (button.closest("nav")) return showPage(button.value as Page);
  if (button.id === "checkUpdates") return void checkForUpdates(true);
  if (button.id === "install") return void startUpdate();
  void run(() => click(button));
});
main.addEventListener("submit", event => {
  event.preventDefault();
  void run(() => submit(event.target as HTMLFormElement));
});
main.addEventListener("change", event => {
  const field = event.target;
  if (!(field instanceof HTMLSelectElement || field instanceof HTMLInputElement)) return;
  if (field.name === "source") {
    for (const input of field.form!.querySelectorAll<HTMLInputElement | HTMLTextAreaElement>("input[type=file], textarea")) {
      input.parentElement!.hidden = input.disabled = (input.type === "file") !== (field.value === "file");
    }
    return;
  }
  if (field.name === "output") {
    field.form!.querySelector("button[type=submit]")!.textContent = field.value === "file" ? "保存先を選択" : "コピー";
    return;
  }
  if (field.name === "group") {
    const input = field.form!.querySelector<HTMLInputElement>("[name=newGroup]")!;
    input.parentElement!.hidden = input.disabled = field.value !== unclassified;
    if (!input.disabled) input.focus();
    return;
  }
  if (field.form || field.type === "search") return;
  void run(() => change(field), true);
});
main.addEventListener("compositionstart", () => { composing = true });
main.addEventListener("compositionend", () => { composing = false });
main.addEventListener("input", event => {
  const input = event.target;
  if (input instanceof HTMLInputElement && input.type === "search") {
    search = input.value;
    offset = 0;
    document.getElementById("entries")!.innerHTML = page === "dict" ? dictionaryEntries() : entries();
  }
});

function hasTransaction(status: UpdateStatus) {
  return !["managed", "offer", "unavailable"].includes(status.phase);
}

function canCheckUpdates() {
  return !checking && !openingRelease && !frozen && !(update && hasTransaction(update));
}

function updateReleaseButtons() {
  const button = document.querySelector<HTMLButtonElement>("#checkUpdates");
  if (button) {
    button.disabled = !canCheckUpdates();
    button.setAttribute("aria-busy", String(checking));
    button.textContent = checking ? "確認中…" : "更新を確認";
    document.getElementById("checkResult")!.textContent = discovery?.message ?? "";
  }
  const link = document.querySelector<HTMLButtonElement>("#releases");
  if (!link) return;
  link.disabled = openingRelease;
  link.setAttribute("aria-busy", String(openingRelease));
  if (openingRelease) link.setAttribute("aria-label", "公式ページを開いています…");
  else link.removeAttribute("aria-label");
}

async function openReleasePage() {
  if (openingRelease) return;
  openingRelease = true;
  updateReleaseButtons();
  try {
    await invoke("open_releases");
  } catch (error) {
    if (document.getElementById("releases")) notify(String(error), true);
  } finally {
    openingRelease = false;
    updateReleaseButtons();
  }
}

function freezeSettings(value: boolean) {
  frozen = value;
  for (const el of app.querySelectorAll<HTMLElement>("nav, main > :not(#update, h1)")) el.inert = value;
}

function renderUpdate() {
  const slot = document.getElementById("update")!;
  const phase = update?.phase;
  if (!state!.config.check_for_updates && !discovery?.manual) {
    discovery = undefined;
    if (update) delete update.token;
  }
  const latest = discovery?.latest;
  const link = (text: string) => `<button class="primary" id="releases" role="link" title="公式リリースページを開く"
    aria-description="公式リリースページを開く">${text}</button>`;
  const install = (text: string) => `<button class="primary" id="install">${text}</button>`;
  let title = "", action = "", style = "";
  if (phase === "repair" || phase === "error" || (phase === "unavailable" && latest)) {
    style = "error";
    title = update?.message || "更新できません。公式ページをご確認ください。";
    action = (update?.token ? install(latest ? `${esc(latest)} への更新を再試行` : "更新を再試行") : "") + link("公式ページ");
  } else if (phase === "done") {
    style = "done";
    title = update?.message || "Kaeru IME を更新しました";
  } else if (update && hasTransaction(update)) {
    style = "progress";
    const labels: Record<string, string> = {
      bootstrap: "復旧用ファイルを取得中…", download: "アップデートを取得中…", verify: "更新ファイルを検証中…",
      waiting: frozen ? "入力の確定を待っています" : "編集中の設定を保存するか、入力を取り消してください",
      applying: "アップデート中…", restarting: "Kaeru IME を再起動中…", restoring: "以前の版に戻しています…",
    };
    title = labels[update.phase] || "更新状況を確認中…";
    const percent = update.percent;
    if (["bootstrap", "download"].includes(update.phase) && typeof percent === "number" && percent >= 0 && percent <= 100) {
      const meter = slot.querySelector<HTMLElement>("[role=progressbar]");
      if (meter && slot.querySelector("strong")?.textContent === title) {
        meter.setAttribute("aria-valuenow", String(percent));
        meter.textContent = `${percent}%`;
        return;
      }
      action = `<span role="progressbar" aria-label="ダウンロードの進み具合" aria-valuenow="${percent}">${percent}%</span>`;
    }
  } else if (latest) {
    title = `Kaeru IME ${latest} が利用できます`;
    action = update?.token ? install("アップデート") : link("アップデート");
  }
  const html = title ? `<div class="group tools ${style}"><strong>${esc(title)}</strong> ${action}</div>` : "";
  if (slot.innerHTML !== html) slot.innerHTML = html;
  updateReleaseButtons();
}

async function followUpdate(status: UpdateStatus) {
  if (!state) return;
  update = status;
  if (status.phase === "repair") {
    freezeSettings(true);
    renderUpdate();
    return;
  }
  if (status.phase === "error" || status.phase === "done") {
    freezeSettings(false);
    renderUpdate();
    if (status.phase === "done") window.setTimeout(() => {
      if (!state) return;
      discovery = undefined;
      update = null;
      renderUpdate();
    }, 2500);
    return;
  }
  if (["applying", "restarting", "restoring"].includes(status.phase)) freezeSettings(true);
  if (status.phase === "waiting" && !frozen && !busy && !refreshing && !choosingFile &&
      !document.querySelector("dialog") && !hasDraft()) {
    freezeSettings(true);
    try {
      await invoke("update_ready");
    } catch (error) {
      // The lease may already be released. Only a terminal reply can restore editing.
      notify(`更新の準備を確認できません。更新結果をお待ちください。 ${error}`, true);
    }
  }
  if (!state) return;
  renderUpdate();
  window.setTimeout(pollUpdate, 300);
}

async function pollUpdate() {
  if (!state) return;
  const status = await invoke<UpdateStatus | null>("update_status").catch(() => null);
  await followUpdate(status ?? { phase: "checking" });
}

async function startUpdate() {
  const token = update?.token;
  if (!token || !state || checking || (!discovery?.manual && !state.config.check_for_updates)) return;
  update = { phase: "checking" };
  renderUpdate();
  try {
    await invoke("start_update", { token });
  } catch (error) {
    return followUpdate({ phase: "error", message: String(error) });
  }
  await pollUpdate();
}

async function checkForUpdates(manual: boolean) {
  if (!state || !canCheckUpdates()) return;
  checking = true;
  discovery = { manual };
  update = null;
  renderUpdate();
  try {
    const version = await invoke<string | null>("check_for_updates", { manual });
    if (!state || !discovery) return;
    if (version === null) {
      if (manual) discovery.message = "最新バージョンです";
      return;
    }
    const status = await invoke<UpdateStatus | null>("update_status");
    if (!state || !discovery) return;
    discovery.latest = version;
    if (status && hasTransaction(status)) return followUpdate(status);
    update = status;
  } catch (error) {
    if (manual && discovery) discovery.message = String(error);
    else console.warn("更新を確認できません。", error);
  } finally {
    checking = false;
    if (state) renderUpdate();
  }
}

async function start() {
  state = await invoke<AppState>("get_state");
  const status = await invoke<UpdateStatus | null>("update_status")
    .catch(error => ({ phase: "error", message: String(error) }));
  document.querySelector("nav")!.innerHTML = Object.entries(pages).map(([key, [label, icon]]) =>
    `<button value="${key}"><img src="/icons/${icon}.png" alt="">${label}</button>`).join("");
  render();
  if (status?.phase === "probe") {
    if (main.querySelector("h1") && main.querySelector("input")) await invoke("probe_ready");
    return;
  }
  darkMode.addEventListener("change", applyTheme);
  window.addEventListener("focus", refresh);
  document.addEventListener("visibilitychange", () => {
    if (frozen) return;
    if (!document.hidden) return void refresh();
    if (page === "learning" || page === "dict") {
      // Keep unfinished entries when hiding the window clears learning suggestions.
      const pack = main.querySelector("#pack");
      const draft = busy ? null : main.querySelector<HTMLDialogElement>("#word-dialog[open]:not(:has([data-delete], [data-action=remove-group], [data-action=export]))");
      draft?.remove();
      clearPersonal();
      render();
      if (pack) document.getElementById("pack")?.replaceWith(pack);
      if (draft) {
        draft.removeAttribute("open");
        main.append(draft);
        draft.showModal();
      }
    }
  });
  window.setInterval(refresh, 3000);
  const notice = sessionStorage.getItem("notice");
  sessionStorage.removeItem("notice");
  if (notice) notify(notice);
  if (status && hasTransaction(status)) return followUpdate(status);
  const c = state.config;
  if (c.check_for_updates) void checkForUpdates(false);
  if (c.auto_update_dicts && c.dict_packs.some(pack => pack.enabled)) {
    notify("オンライン辞書を更新しています…");
    await run(async () => {
      if (await updateState("update_all_dict_packs")) notify("辞書を更新しました");
    });
  }
}

async function lockSettings(error: unknown) {
  if (state) void invoke("discard_update_offer").catch(() => {});
  discovery = undefined;
  clearPersonal();
  state = undefined;
  document.querySelector("nav")!.replaceChildren();
  main.textContent = "読み込み中…";
  const reload = () => {
    sessionStorage.setItem("notice", recreated.settings);
    window.location.reload();
  };
  const message = await explain("settings", error);
  if (message === undefined) return reload();
  main.innerHTML = message;
  main.querySelector<HTMLButtonElement>("#retry")!.onclick = () => window.location.reload();
  const recreate = main.querySelector<HTMLButtonElement>("#recreate");
  if (recreate) recreate.onclick = () => confirmRecreate("settings", () =>
    void invoke("recreate", { store: "settings", expected: "unreadable" }).then(reload, e => notify(String(e), true)));
}

void start().catch(lockSettings);
