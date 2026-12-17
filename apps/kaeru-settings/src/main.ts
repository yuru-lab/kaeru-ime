import "./styles.css";
import { invoke } from "@tauri-apps/api/core";

interface UserDictEntry {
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

interface HistoryEntry extends UserDictEntry {
  count: number;
}

interface LocalStats {
  conversions: number;
  commits: number;
  ai_reranks: number;
  response_samples: number;
  last_updated_unix: number;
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
  learning_history_enabled: boolean;
  history_limit: number;
  ai_rerank_enabled: boolean;
  active_model: string;
  live_conversion_enabled: boolean;
  inline_prediction_enabled: boolean;
  zero_query_prediction_enabled: boolean;
  auto_ascii_enabled: boolean;
  show_candidates_on_second_space: boolean;
  gpu_offload: boolean;
  v2_threads: number;
  toggle_ascii_key: boolean;
  theme: string;
  auto_update_dicts: boolean;
  dict_packs: DictPackSource[];
  suggest_compounds: boolean;
  suggestion_limit: number;
  notify_compound_suggestions: boolean;
  active_style_preset: string;
  style_profiles: StyleProfile[];
  max_candidates: number;
  user_dictionary: UserDictEntry[];
  rewriters: RewriterConfig;
}

interface InstalledAssetInfo {
  name: string;
  license: string;
  detail: string;
}

interface AppState {
  config: UserConfig;
  suggestions: UserDictEntry[];
  history_entries: HistoryEntry[];
  stats: LocalStats;
  avg_response_ms: number;
  installed_assets: InstalledAssetInfo[];
}

const pages = {
  input: ["入力と変換", "keyboard"],
  dict: ["ユーザー辞書", "book"],
  style: ["表記統一", "letter-case"],
  history: ["学習履歴", "clock"],
  settings: ["詳細設定", "adjustments-horizontal"],
};
type Page = keyof typeof pages;

const app = document.querySelector<HTMLElement>("#app")!;
const main = document.querySelector("main")!;
const toast = document.querySelector<HTMLElement>("#toast")!;
let state: AppState;
let page: Page = "input";
const darkMode = matchMedia("(prefers-color-scheme: dark)");
let busy = false;
let toastTimer: number;
let ruleIndex = -1;
let search = "";
let offset = 0;

function esc(value: string) {
  return value.replace(/[&<>"]/g, ch => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[ch]!);
}

function notify(message: string, error = false) {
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
    <input type="number" name="${key}" required min="${min}" max="${max}" value="${state.config[key]}"></label>`;
}

function inputPage(c: UserConfig) {
  const live = c.live_conversion_enabled;
  const ai = c.ai_rerank_enabled && c.active_model !== "none";
  return `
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
        ${select("優先するモデル", "active_model", c.active_model,
          { kaeru_large: "Kaeru Large", kaeru_medium: "Kaeru Medium", kaeru_small: "Kaeru Small" })}
        ${numberField("変換候補の上限", "max_candidates", 4, 64)}
        ${select("CPUスレッド数の上限", "v2_threads", c.v2_threads, { 1: "1", 2: "2", 4: "4" })}
        ${toggle("GPUを使う（対応環境のみ）", "gpu_offload", c.gpu_offload)}
        <p>モデルやCPU・GPUの変更は、変換エンジンの再起動後に反映されます。</p>` : ""}
    </div></section>`;
}

function textField(name: string, label: string, value = "", optional = false) {
  return `<input name="${name}" aria-label="${label}" placeholder="${label}" value="${esc(value)}" ${optional ? "" : "required"}>`;
}

function dictionaryPage(s: AppState) {
  const c = s.config;
  return `
    <form class="group" id="word">
      ${textField("reading", "よみ（かえる）")}${textField("surface", "表記（蛙）")}
      <button class="primary">登録</button>
    </form>
    ${listSection("辞書")}
    ${s.suggestions.length ? `<section><h2>登録候補</h2><div class="group">
      ${s.suggestions.map((item, i) => `
        <form data-suggestion="${i}">
          ${textField("reading", "よみ", item.reading)}${textField("surface", "表記", item.surface)}
          <button class="primary">登録</button><button type="button" data-dismiss="${i}">見送る</button>
        </form>`).join("")}</div></section>` : ""}
    <section><h2>辞書の管理</h2><div class="group">
      <div class="tools">
        <input hidden type="file" id="file" accept=".txt,.tsv,.csv">
        <button id="import">TSV・CSVを読み込む</button><button id="copy">TSVをコピー</button>
      </div>
      ${toggle("単語の登録を提案", "suggest_compounds", c.suggest_compounds)}
      ${c.suggest_compounds ? numberField("登録候補の上限", "suggestion_limit", 1, 50)
        + toggle("登録候補を通知", "notify_compound_suggestions", c.notify_compound_suggestions) : ""}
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

function listSection(title: string) {
  return `<section class="group list"><input type="search" placeholder="よみ・表記で検索" aria-label="${title}を検索" value="${esc(search)}">
    <div id="entries">${entries()}</div></section>`;
}

function entries() {
  const history = page === "history";
  const items = history ? state.history_entries : state.config.user_dictionary;
  const results = items.map((item, index) => ({ item, index }))
    .filter(({ item }) => item.reading.includes(search) || item.surface.includes(search));
  const size = 10;
  const total = results.length;
  if (!total) return `<p class="empty">${search ? "一致する単語がありません" : history ? "学習履歴はまだありません" : "登録した単語がここに表示されます"}</p>`;
  offset = Math.min(offset, Math.floor((total - 1) / size) * size);
  return `<table><thead><tr><th>よみ</th><th>表記</th>${history ? "<th>回数</th>" : ""}<th>${total} 件</th></tr></thead>
    <tbody>${results.slice(offset, offset + size).map(({ item, index }) => `
      <tr><td>${esc(item.reading)}</td><td><b>${esc(item.surface)}</b></td>
      ${"count" in item ? `<td>${item.count}</td>` : ""}
      <td><button class="danger" data-delete="${index}" aria-label="${esc(item.surface)}を削除">削除</button></td></tr>`).join("")}</tbody>
    </table>${total > size ? `<div class="pager">
      <button data-offset="${offset - size}" ${!offset ? "disabled" : ""}>前へ</button>
      ${offset + 1}〜${Math.min(offset + size, total)} / ${total}
      <button data-offset="${offset + size}" ${offset + size >= total ? "disabled" : ""}>次へ</button></div>` : ""}`;
}

function historyPage(s: AppState) {
  const c = s.config;
  return `
    <div class="group">
      ${toggle("変換履歴を学習する", "learning_history_enabled", c.learning_history_enabled)}
      ${numberField("保存する履歴の上限", "history_limit", 100, 5000)}
    </div>
    ${listSection("学習履歴")}
    ${s.history_entries.length ? '<button class="danger" id="clear">履歴をすべて削除</button>' : ""}`;
}

function profile(c: UserConfig) {
  return c.style_profiles.find(p => p.id === c.active_style_preset);
}

function stylePage(c: UserConfig) {
  const active = profile(c);
  const rule = active?.rules[ruleIndex];
  return `
    <div class="group">
      ${select("文章スタイル", "active_style_preset", c.active_style_preset,
        { none: "オフ", ...Object.fromEntries(c.style_profiles.map(p => [p.id, p.name])) })}
    </div>
    <section><h2>スタイルの管理</h2><div class="group">
      <form id="create">${textField("name", "新しいスタイル名")}<button>作成</button></form>
      ${active ? `<form id="rename">${textField("name", "スタイル名", active.name)}
        <button>名前を変更</button><button type="button" id="removeStyle" class="danger">削除</button></form>` : ""}
    </div></section>
    ${active ? `<section><h2>${rule ? "ルールの編集" : "表記ルール"}</h2><div class="group">
      <form id="rule">
        ${textField("from", "変換前", rule?.from)}${textField("to", "変換後", rule?.to)}
        ${textField("note", "メモ（任意）", rule?.note ?? "", true)}
        <button class="primary">${rule ? "保存" : "追加"}</button>
        ${rule ? '<button type="button" id="cancel">取消</button>' : ""}
      </form>
      ${active.rules.length ? `<table><thead><tr><th>変換前</th><th>変換後</th><th>メモ</th><th></th></tr></thead>
        <tbody>${active.rules.map((r, i) => `<tr><td>${esc(r.from)}</td><td><b>${esc(r.to)}</b></td>
          <td>${esc(r.note ?? "")}</td><td><button data-edit="${i}">編集</button>
          <button class="danger" data-delete-rule="${i}">削除</button></td></tr>`).join("")}</tbody></table>` : ""}</div></section>`
      : "<p>文章スタイルを選ぶと、変換時に優先する表記を指定できます。</p>"}`;
}

function settingsPage(s: AppState) {
  const c = s.config;
  const plugins = {
    date_weekday: "日付・曜日", calc: "計算・税・割引", number_format: "数値・和暦",
    symbols: "記号", unix_epoch: "UNIX時刻", uuid: "UUID生成", base_convert: "2進数・16進数",
  };
  return `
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
    <section><h2>この端末の統計</h2><div class="group">
      <p>変換 ${s.stats.conversions} 回　確定 ${s.stats.commits} 回　AI変換 ${s.stats.ai_reranks} 回</p>
      ${s.stats.response_samples ? `<p>平均応答時間 ${s.avg_response_ms.toFixed(1)} ms</p>` : ""}
      <div class="tools"><button class="danger" id="reset">統計をリセット</button></div>
    </div></section>`;
}

function applyTheme() {
  const theme = state.config.theme;
  document.documentElement.dataset.theme = theme === "system" ? (darkMode.matches ? "dark" : "light") : theme;
}

function render(navigate = false) {
  const c = state.config;
  applyTheme();
  const focus = document.activeElement;
  const position = navigate ? 0 : main.scrollTop;
  const content = {
    input: () => inputPage(c),
    dict: () => dictionaryPage(state),
    style: () => stylePage(c),
    history: () => historyPage(state),
    settings: () => settingsPage(state),
  };
  main.innerHTML = `<h1>${pages[page][0]}</h1>${content[page]()}`;
  main.scrollTop = position;
  if (!navigate && (focus instanceof HTMLInputElement || focus instanceof HTMLSelectElement) && focus.name) {
    const selected = focus.type === "radio" ? ":checked" : "";
    main.querySelector<HTMLElement>(`[name="${focus.name}"]${selected}`)?.focus({ preventScroll: true });
  }
  for (const button of app.querySelectorAll<HTMLButtonElement>("nav button")) {
    button.setAttribute("aria-current", button.value === page ? "page" : "false");
  }
}

function showPage(next: Page) {
  page = next;
  offset = 0;
  search = "";
  ruleIndex = -1;
  render(true);
  if (page !== "input") void refresh();
}

function editing() {
  return main.querySelector("form:focus-within, input:focus, select:focus") ||
    [...main.querySelectorAll<HTMLInputElement>("form input")].some(el => el.value !== el.defaultValue);
}

async function refresh() {
  if (!state || busy || document.hidden || editing()) return;
  const previous = state;
  try {
    const fresh = await invoke<AppState>("get_state");
    if (busy || previous !== state || editing()) return;
    if (JSON.stringify(fresh) === JSON.stringify(state)) return;
    state = fresh;
    render();
  } catch (error) {
    notify(String(error), true);
  }
}

async function save(config: UserConfig, message = "保存しました") {
  state = await invoke<AppState>("save_config", { config });
  render();
  notify(message);
}

async function change(control: HTMLInputElement | HTMLSelectElement) {
  const c = structuredClone(state.config);
  const key = control.name;
  const value = control.value;
  if (control instanceof HTMLInputElement && control.type === "file") {
    const file = control.files?.[0];
    if (!file) return;
    const added = await invoke<number>("import_tsv", { tsv: await file.text() });
    state = await invoke<AppState>("get_state");
    render();
    return notify(`${added} 語を読み込みました`);
  }
  if (control instanceof HTMLInputElement && control.type === "checkbox") {
    if (control.dataset.pack !== undefined) {
      c.dict_packs[Number(control.dataset.pack)].enabled = control.checked;
    } else if (control.closest("#plugins")) {
      c.rewriters[key as keyof RewriterConfig] = control.checked;
    } else {
      Object.assign(c, { [key]: control.checked });
      if (key === "ai_rerank_enabled") {
        c.prediction_ai_rerank = control.checked;
        if (control.checked && c.active_model === "none") c.active_model = "kaeru_large";
      }
    }
  } else if (control.type === "number" || key === "v2_threads") {
    if (!control.checkValidity()) {
      notify(control.validationMessage, true);
      control.value = String(c[key as keyof UserConfig]);
      return;
    }
    if (key === "history_limit" && Number(value) < state.history_entries.length &&
        !confirm("上限を超えた古い履歴は削除されます。変更しますか？")) {
      control.value = String(c.history_limit);
      return;
    }
    if (key === "suggestion_limit" && Number(value) < state.suggestions.length &&
        !confirm("上限を超えた登録候補は削除されます。変更しますか？")) {
      control.value = String(c.suggestion_limit);
      return;
    }
    Object.assign(c, { [key]: Number(value) });
  } else if (key === "show_candidates_on_second_space" || key === "live_conversion_enabled") {
    c[key] = value === "true";
  } else if (key === "active_style_preset" || key === "theme" || key === "active_model") {
    c[key] = value;
    if (key === "active_style_preset") ruleIndex = -1;
  } else return;
  const restart = c.active_model !== state.config.active_model || key === "v2_threads" || key === "gpu_offload";
  await save(c);
  if (restart && !await invoke<boolean>("restart_ibus_engine")) notify("反映するには変換エンジンを再起動してください");
}

async function submit(form: HTMLFormElement) {
  const c = structuredClone(state.config);
  const data = new FormData(form);
  const field = (name: string) => String(data.get(name) ?? "").trim();
  const reading = field("reading"), surface = field("surface"), name = field("name");
  const active = profile(c);
  if (form.dataset.suggestion !== undefined || form.id === "word") {
    if (!reading || !surface) return notify("よみと表記を入力してください", true);
    if (form.dataset.suggestion !== undefined) {
      state = await invoke<AppState>("approve_suggestion", { index: Number(form.dataset.suggestion), reading, surface });
      render();
      return notify("単語を登録しました");
    }
    if (c.user_dictionary.some(e => e.reading === reading && e.surface === surface)) {
      return notify("すでに登録されている単語です", true);
    }
    c.user_dictionary.unshift({ reading, surface });
    search = "";
    offset = 0;
    await save(c, "単語を登録しました");
    main.querySelector<HTMLInputElement>("#word input")?.focus();
    return;
  }
  if (form.id === "pack") {
    const url = field("url");
    if (!name || !url.startsWith("https://")) return notify("辞書名と https:// のURLを入力してください", true);
    c.dict_packs.push({ name, url, enabled: true, entry_count: 0, last_updated_unix: 0 });
    return save(c, "追加しました。「更新」で辞書を取得できます");
  }
  if (form.id === "rule" && active) {
    const from = field("from"), to = field("to"), note = field("note") || null;
    if (!from || !to || from === to) return notify("変換前と変換後に異なる表記を入力してください", true);
    if (ruleIndex === -1) active.rules.unshift({ from, to, note });
    else active.rules[ruleIndex] = { from, to, note };
  } else if (!name) {
    return notify("スタイル名を入力してください", true);
  } else if (form.id === "create") {
    c.active_style_preset = `custom_${Date.now()}`;
    c.style_profiles.push({ id: c.active_style_preset, name, rules: [] });
  } else if (form.id === "rename" && active) {
    active.name = name;
  }
  ruleIndex = -1;
  await save(c);
}

async function click(button: HTMLButtonElement) {
  const d = button.dataset;
  const id = button.id;
  if (d.offset !== undefined) {
    offset = Number(d.offset);
    render();
    return main.querySelector("table")?.scrollIntoView({ block: "start" });
  }
  if (id === "import") return document.getElementById("file")!.click();
  if (id === "copy") {
    await navigator.clipboard.writeText(await invoke<string>("export_tsv"));
    return notify("辞書をコピーしました");
  }
  const c = structuredClone(state.config);
  const active = profile(c);
  if (d.delete !== undefined && page === "dict") {
    c.user_dictionary.splice(Number(d.delete), 1);
    return save(c, "単語を削除しました");
  }
  if (d.remove !== undefined) {
    if (!confirm("このオンライン辞書を削除しますか？")) return;
    c.dict_packs.splice(Number(d.remove), 1);
    return save(c);
  }
  if (id === "removeStyle" && active) {
    if (!confirm(`「${active.name}」とすべてのルールを削除しますか？`)) return;
    c.style_profiles.splice(c.style_profiles.indexOf(active), 1);
    c.active_style_preset = "none";
    ruleIndex = -1;
    return save(c);
  }
  if (d.edit !== undefined || id === "cancel") {
    ruleIndex = id === "cancel" ? -1 : Number(d.edit);
    render();
    return main.querySelector<HTMLInputElement>("#rule input")?.focus();
  }
  if (d.deleteRule !== undefined && active) {
    active.rules.splice(Number(d.deleteRule), 1);
    ruleIndex = -1;
    return save(c);
  }
  if (d.delete !== undefined && page === "history") {
    const { reading, surface } = state.history_entries[Number(d.delete)];
    state = await invoke<AppState>("delete_history_entry", { reading, surface });
  } else if (id === "clear") {
    if (!confirm("学習履歴をすべて削除しますか？ この操作は取り消せません。")) return;
    state = await invoke<AppState>("clear_history");
  } else if (id === "reset") {
    if (!confirm("この端末の統計をリセットしますか？")) return;
    state = await invoke<AppState>("reset_stats");
  } else if (d.dismiss !== undefined) {
    state = await invoke<AppState>("dismiss_suggestion", { index: Number(d.dismiss) });
  } else if (id === "updateAll" || d.update !== undefined) {
    notify("辞書を更新しています…");
    state = id === "updateAll" ? await invoke<AppState>("update_all_dict_packs")
      : await invoke<AppState>("update_dict_pack", { index: Number(d.update) });
    notify("辞書を更新しました");
  } else return;
  render();
}

async function run(action: () => Promise<void>, restore = false) {
  if (busy) return notify("処理中です。完了後にもう一度お試しください");
  busy = true;
  try {
    await action();
  } catch (error) {
    notify(String(error), true);
    if (restore) render();
  } finally {
    busy = false;
  }
}

app.addEventListener("click", event => {
  const button = (event.target as Element).closest("button");
  if (!button || (button.form && button.type === "submit")) return;
  if (button.closest("nav")) return showPage(button.value as Page);
  void run(() => click(button));
});
main.addEventListener("submit", event => {
  event.preventDefault();
  void run(() => submit(event.target as HTMLFormElement));
});
main.addEventListener("change", event => {
  const field = event.target;
  if (!(field instanceof HTMLSelectElement || field instanceof HTMLInputElement)) return;
  if (field.form || field.type === "search") return;
  void run(() => change(field), true);
});
main.addEventListener("input", event => {
  const input = event.target;
  if (input instanceof HTMLInputElement && input.type === "search") {
    search = input.value;
    offset = 0;
    document.getElementById("entries")!.innerHTML = entries();
  }
});

async function start() {
  state = await invoke<AppState>("get_state");
  document.querySelector("nav")!.innerHTML = Object.entries(pages).map(([key, [label, icon]]) =>
    `<button value="${key}"><img src="/icons/${icon}.png" alt="">${label}</button>`).join("");
  render();
  const c = state.config;
  if (c.auto_update_dicts && c.dict_packs.some(pack => pack.enabled)) {
    notify("オンライン辞書を更新しています…");
    await run(async () => {
      state = await invoke<AppState>("update_all_dict_packs");
      render();
      notify("辞書を更新しました");
    });
  }
  darkMode.addEventListener("change", applyTheme);
  window.addEventListener("focus", refresh);
  window.setInterval(() => {
    if (page === "history" || page === "dict") void refresh();
  }, 3000);
}

void start().catch(error => main.textContent = `設定を読み込めませんでした。 ${error}`);
