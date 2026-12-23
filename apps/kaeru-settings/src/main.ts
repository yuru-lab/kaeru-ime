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
  legacy: boolean;
  can_import: boolean;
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
  private_enabled: boolean;
  learning_limit: number;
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
  check_for_updates: boolean;
  auto_update_dicts: boolean;
  dict_packs: DictPackSource[];
  suggest_compounds: boolean;
  suggestion_limit: number;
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
  encrypted_settings: boolean;
  plaintext: string[];
  config: UserConfig;
  stats: LocalStats;
  avg_response_ms: number;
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
let ruleIndex = -1;
let search = "";
let offset = 0;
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

let managed = false;
let latest = "";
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

const unclassified = "未分類";
const chevron = '<svg viewBox="0 0 18 18" aria-hidden="true"><path d="m6 3 6 6-6 6"/></svg>';
const folder = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M2 6a2 2 0 0 1 2-2h5l3 3h8a2 2 0 0 1 2 2v9a2 2 0 0 1-2 2H4a2 2 0 0 1-2-2Z"/><path d="M2 10h20"/></svg>';
let opened: Set<string> | undefined;
const collapsedMatches = new Set<string>();
let detail: { group: string; page: number; query: string; scroll: number } | undefined;

function destination(groups: Set<string>, source?: string) {
  const selected = detail?.group ?? "";
  const needsName = source === "" && groups.size === 1;
  return `<label>${source === undefined ? "登録先" : "移動先"}の辞書<select name="group">
    ${[...groups].filter(g => g !== source).map(g =>
      `<option value="${esc(g)}" ${g === selected ? "selected" : ""}>${esc(g || unclassified)}</option>`).join("")}
    <option value="${unclassified}">＋ 新しい辞書</option>
  </select></label>
  <label ${needsName ? "" : "hidden"}>新しい辞書名<input name="newGroup" placeholder="例　趣味" ${needsName ? "" : "disabled"} required></label>`;
}

function dictionaryHeader(words: UserDictEntry[]) {
  if (detail && !words.some(w => (w.group ?? "") === detail!.group)) detail = undefined;
  return `${detail ? '<button class="link" id="back">‹　辞書一覧に戻る</button>' : ""}
    <header><h1>${detail ? esc(detail.group || unclassified) : pages.dict[0]}</h1>
      <button id="batch">一括登録</button>
      <button class="primary" id="new-word"><span aria-hidden="true">＋</span> 単語を登録</button>
    </header>`;
}

function dictionaryEntries() {
  const groups = new Map<string, { total: number; hits: number[] }>();
  const words = state!.config.user_dictionary;
  const query = (detail?.query ?? search).trim().toLowerCase();
  let count = 0;
  words.forEach(({ group = "", reading, surface }, index) => {
    if (detail && group !== detail.group) return;
    if (!groups.has(group)) groups.set(group, { total: 0, hits: [] });
    const entries = groups.get(group)!;
    entries.total++;
    if (reading.toLowerCase().includes(query) || surface.toLowerCase().includes(query)) {
      entries.hits.push(index);
      count++;
    }
  });
  opened ??= new Set(groups.size === 1 ? groups.keys() : []);
  const matches = [...groups].filter(([, group]) => group.hits.length);
  const expanded = (group: string) => query ? !collapsedMatches.has(group) : opened!.has(group);
  const pages = Math.ceil(count / 10);
  if (detail) detail.page = Math.max(0, Math.min(detail.page, pages - 1));
  const start = (detail?.page ?? 0) * 10;
  const range = count ? `${start + 1}〜${Math.min(start + 10, count)}件 / ` : "";
  const summary = detail ? `${range}${query ? "一致 " : "全"}${count}件`
    : query ? `${matches.length}辞書で ${count}件が一致` : `${matches.length}辞書　全${count}件`;
  const tools = detail && pages > 1 ? `<div>
    <button aria-label="前のページ" data-page="${detail.page - 1}" ${start ? "" : "disabled"}>‹</button>
    <select id="dictionary-page" aria-label="ページを選択">${Array.from({ length: pages }, (_, i) =>
      `<option value="${i}" ${i === detail!.page ? "selected" : ""}>${i + 1} / ${pages} ページ</option>`).join("")}</select>
    <button aria-label="次のページ" data-page="${detail.page + 1}" ${start + 10 >= count ? "disabled" : ""}>›</button></div>`
    : !detail && count ? `<button class="link" id="fold">${matches.some(([g]) => expanded(g)) ? "すべて閉じる" : "すべて開く"}</button>` : "";
  const list = matches.map(([name, { hits, total }]) => {
    const rows = hits.slice(start, detail ? start + 10 : 3).map(i => {
      const { reading, surface } = words[i];
      return `<tr><td>${esc(reading)}</td><td><b>${esc(surface)}</b></td><td>
        <button class="link" data-move="${i}" aria-label="${esc(surface)}を移動">移動</button>
        <button class="link danger" data-delete="${i}" aria-label="${esc(surface)}を削除">削除</button>
      </td></tr>`;
    }).join("");
    const table = `<table><thead><tr><th>よみ</th><th>表記</th><th></th></tr></thead><tbody>${rows}</tbody></table>`;
    if (detail) return `<div class="group">${table}</div>`;
    return `<details class="group" data-group="${esc(name)}" ${expanded(name) ? "open" : ""}>
      <summary>${chevron}${folder}${esc(name || unclassified)}<span>${query ? hits.length + " / " : ""}${total}件</span></summary>
      ${table}
      ${hits.length > 3 ? `<button class="link" data-more="${esc(name)}">
        ${query ? "検索結果" + hits.length + "件をすべて見る" : hits.length + "件すべてを見る"}${chevron}</button>` : ""}
    </details>`;
  }).join("");
  return `<div class="pager"><span aria-live="polite">${summary}</span>${tools}</div>
    ${list || `<p class="empty">${query ? "一致する単語がありません" : "登録した単語がここに表示されます"}</p>`}`;
}

function dictionaryGroups() {
  return new Set(["", ...state!.config.user_dictionary.map(w => w.group ?? "")]);
}

function editWord(button: HTMLButtonElement) {
  const { move, delete: remove } = button.dataset;
  const index = move ?? remove;
  const item = index === undefined ? undefined : state!.config.user_dictionary[Number(index)];
  const batch = button.id === "batch";
  const group = item ? item.group ?? "" : undefined;
  const title = item ? `「${esc(item.surface)}」${move ? "の移動先" : `を「${esc(group || unclassified)}」から削除しますか？`}`
    : batch ? "単語を一括登録" : "単語の登録";
  const fields = batch ? `<label class="wide">貼り付ける単語（よみ・表記をタブかカンマで区切る）
      <textarea rows="3" name="tsv" placeholder="かいぎ,定例会議"></textarea></label>
      <label class="wide">またはファイルから読み込む（TSV・CSV）<input type="file" accept=".txt,.tsv,.csv"></label>`
    : item ? "" : `<label>単語<input name="surface" placeholder="例　雨蛙" required></label>
      <label>よみ<input name="reading" placeholder="例　あまがえる" required></label>`;
  const html = `<form class="group" id="word" autocomplete="off"><strong>${title}</strong>
    ${fields}${remove ? "" : destination(dictionaryGroups(), group)}
    <div><button type="button" id="cancel-word">キャンセル</button>
      <button type="submit" class="${remove ? "danger" : "primary"}">${remove ? "削除" : move ? "移動する" : "登録"}</button></div>
    </form>`;
  const row = button.closest("tr");
  if (row) row.insertAdjacentHTML("afterend", `<tr><td colspan="3">${html}</td></tr>`);
  else document.getElementById("update")!.insertAdjacentHTML("afterend", html);
  const form = main.querySelector<HTMLFormElement>("#word")!;
  Object.assign(form.dataset, button.dataset, { trigger: button.id });
  const file = form.querySelector<HTMLInputElement>("input[type=file]");
  if (file) file.onclick = () => {
    choosingFile = true;
    file.oncancel = file.onchange = () => { choosingFile = false };
  };
  const cancel = () => {
    (form.closest("tr") ?? form).remove();
    (document.getElementById(button.id) ?? button).focus();
  };
  form.querySelector("#cancel-word")!.addEventListener("click", cancel);
  form.onkeydown = event => {
    const { key } = event;
    if (key === "Escape" && !event.isComposing) {
      event.preventDefault();
      cancel();
    }
  };
  form.querySelector<HTMLElement>("input, textarea, select, button")!.focus();
}

function dictionaryPage(s: AppState) {
  const c = s.config;
  const hint = `${detail ? "この辞書" : "すべての辞書"}をよみ・表記で検索`;
  const groups = dictionaryGroups();
  return `<div id="dictionary">
    <label><svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="10" cy="10" r="6.75"/><path d="M15 15l6 6"/></svg>
      <input type="search" autocomplete="off" autocorrect="off" spellcheck="false" placeholder="${hint}" aria-label="${hint}" value="${esc(detail?.query ?? search)}">
    </label>
    <div id="entries">${dictionaryEntries()}</div>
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
      <div class="tools">
        <button id="copy">全単語をTSVでコピー</button><small>よみ・表記・品詞の3列です。辞書名は含みません。</small>
      </div>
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
    ${learning.legacy ? `<div class="group"><div class="setting">旧版の履歴が平文で残っています。
      ${learning.can_import ? '<button id="preview">移行内容を確認</button>' : ""}</div></div>` : ""}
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
  const discovery = "起動時に GitHub で更新を確認する";
  const disclosure = "初回のアップデートでは復旧用に現在のバージョンも GitHub に伝え、最大2バージョン分をダウンロードします。";
  return `
    <div class="group">
      ${select("テーマ", "theme", c.theme, { system: "システムに合わせる", light: "ライト", dark: "ダーク" })}
      ${toggle(managed ? `<span>${discovery}<small>${disclosure}</small></span>` : discovery, "check_for_updates", c.check_for_updates)}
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
  const header = page === "dict" ? dictionaryHeader(c.user_dictionary) : `<h1>${pages[page][0]}</h1>`;
  main.innerHTML = `${header}
    <div id="update" role="status" aria-atomic="true"></div>${content[page]()}`;
  renderUpdate();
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
  opened = detail = undefined;
  collapsedMatches.clear();
}

function showPage(next: Page) {
  clearPersonal();
  page = next;
  ruleIndex = -1;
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
  return main.querySelector("#word, form:focus-within, input:focus, select:focus") || hasDraft();
}

function editingDictionary() {
  return page === "dict" && (main.querySelector("#word") || hasDraft());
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
      if (request !== generation || (learning?.version === result.version && learning.legacy === result.legacy)) return;
      document.querySelector("dialog")?.remove();
      if (learning && document.activeElement?.matches("input[type=search]")) {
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

async function save(config: UserConfig, message = "保存しました") {
  if (!state) return;
  if (await updateState("save_config", { config, previous: state.config })) notify(message);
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
        if (control.checked && c.active_model === "none") c.active_model = "kaeru_large";
      }
    }
  } else if (control.type === "number" || key === "v2_threads") {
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
  } else if (key === "active_style_preset" || key === "theme" || key === "active_model") {
    c[key] = value;
    if (key === "active_style_preset") ruleIndex = -1;
  } else return;
  const restart = c.active_model !== state.config.active_model || key === "v2_threads" || key === "gpu_offload";
  await save(c);
  if (restart && !await invoke<boolean>("restart_ibus_engine")) notify("反映するには変換エンジンを再起動してください");
}

async function submitWord(form: HTMLFormElement, data: FormData, reading: string, surface: string) {
  const previous = state!.config;
  const view = document.getElementById("dictionary")!;
  const { move, delete: remove, suggestion } = form.dataset;
  let group = String(data.get("group") ?? "");
  if (group === unclassified) {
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
    if (data.has("tsv")) {
      const text = String(data.get("tsv"));
      const file = form.querySelector<HTMLInputElement>("input[type=file]")!.files?.[0];
      if (!!text.trim() === !!file) return notify("単語の貼り付けかファイルの選択のどちらか一方を行ってください。", true);
      const tsv = file ? await file.text() : text;
      if (!form.isConnected || state?.config !== previous) return;
      const added = await invoke<number>("import_tsv", { tsv, group, previous });
      message = added ? `${added} 語を読み込みました` : "追加は0件です。重複とよみ・表記の区切りを確認してください。";
      result = await invoke<AppState>("get_state");
    } else {
      if (!move && !remove) {
        if (!reading || !surface) return notify("よみと表記を入力してください", true);
        if (previous.user_dictionary.some(e => e.reading === reading && e.surface === surface)) {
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
        } else if (move) {
          config.user_dictionary[Number(move)].group = group;
          message = "単語を移動しました";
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
  if (!remove && (!move || !detail) && result.config.user_dictionary.some(w => (w.group ?? "") === group)) {
    opened!.add(group);
    if (detail) Object.assign(detail, { group, page: 0, query: "" });
    else search = "";
  }
  generation++;
  state = result;
  render();
  notify(message);
  main.querySelector<HTMLInputElement>("input[type=search]")!.focus({ preventScroll: true });
}

function changeDictionaryPage(next: string) {
  detail!.page = Number(next);
  document.getElementById("entries")!.innerHTML = dictionaryEntries();
  document.getElementById("dictionary-page")?.focus();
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
  if (!state) return;
  const d = button.dataset;
  const id = button.id;
  if (d.offset !== undefined) {
    offset = Number(d.offset);
    render();
    return main.querySelector("table")?.scrollIntoView({ block: "start" });
  }
  if (id === "retry") return showPage(page);
  if (id === "recreate") {
    return confirmRecreate("learning", () => void run(async () => {
      await invoke("recreate", { store: "learning", expected: "unreadable" });
      showPage(page);
      notify(recreated.learning);
    }));
  }
  if (page === "learning") return manageLearning(button);
  if (page === "dict") {
    if (id === "new-word" || id === "batch" || d.move || d.delete) {
      const form = main.querySelector<HTMLFormElement>("#word");
      if (form) {
        const same = id ? form.dataset.trigger === id
          : d.move === form.dataset.move && d.delete === form.dataset.delete;
        (form.closest("tr") ?? form).remove();
        if (same) return button.focus();
      }
      return editWord(button);
    }
    if (d.page) return changeDictionaryPage(d.page);
    if (d.more !== undefined) {
      detail = { group: d.more, query: search, page: 0, scroll: main.scrollTop };
      render(true);
      return main.querySelector<HTMLInputElement>("input[type=search]")!.focus();
    }
    if (id === "back" && detail) {
      const { scroll, group } = detail;
      detail = undefined;
      render();
      main.scrollTop = scroll;
      const target = [...main.querySelectorAll<HTMLElement>("[data-group]")].find(el => el.dataset.group === group);
      return (target?.querySelector("summary") ?? main.querySelector<HTMLInputElement>("input[type=search]"))?.focus({ preventScroll: true });
    }
    if (id === "fold") {
      const expand = !main.querySelector("details[open]");
      for (const box of main.querySelectorAll("details")) box.open = expand;
      return;
    }
  }
  if (id === "copy") {
    await navigator.clipboard.writeText(await invoke<string>("export_tsv"));
    return notify("辞書をコピーしました");
  }
  const c = structuredClone(state.config);
  const active = profile(c);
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

app.addEventListener("click", event => {
  const button = (event.target as Element).closest("button");
  if (!state || frozen || !button || (button.form && button.type === "submit")) return;
  if (!button.isConnected) return;
  if (button.closest("nav")) return showPage(button.value as Page);
  if (button.id === "install") return void startUpdate();
  if (button.id === "releases") return void openReleasePage();
  void run(() => click(button));
});
main.addEventListener("submit", event => {
  event.preventDefault();
  void run(() => submit(event.target as HTMLFormElement));
});
main.addEventListener("change", event => {
  const field = event.target;
  if (!(field instanceof HTMLSelectElement || field instanceof HTMLInputElement)) return;
  if (field.id === "dictionary-page") return changeDictionaryPage(field.value);
  if (field.name === "group") {
    const input = field.form!.querySelector<HTMLInputElement>("[name=newGroup]")!;
    input.parentElement!.hidden = input.disabled = field.value !== unclassified;
    if (!input.disabled) input.focus();
    return;
  }
  if (field.form || field.type === "search") return;
  void run(() => change(field), true);
});
main.addEventListener("toggle", event => {
  const box = event.target;
  if (!(box instanceof HTMLDetailsElement) || box.dataset.group === undefined) return;
  const group = box.dataset.group;
  if (search.trim()) {
    if (box.open) collapsedMatches.delete(group);
    else collapsedMatches.add(group);
  } else if (box.open) opened!.add(group);
  else opened!.delete(group);
  if (!box.open) box.querySelector("#word")?.closest("tr")?.remove();
  document.getElementById("fold")!.textContent = main.querySelector("details[open]") ? "すべて閉じる" : "すべて開く";
}, true);
main.addEventListener("compositionstart", () => { composing = true });
main.addEventListener("compositionend", () => { composing = false });
main.addEventListener("input", event => {
  const input = event.target;
  if (input instanceof HTMLInputElement && input.type === "search") {
    if (detail) {
      detail.query = input.value;
      detail.page = 0;
    } else {
      search = input.value;
      collapsedMatches.clear();
      offset = 0;
    }
    document.getElementById("entries")!.innerHTML = page === "dict" ? dictionaryEntries() : entries();
  }
});

function updateReleaseButton() {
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
  updateReleaseButton();
  try {
    await invoke("open_releases");
  } catch (error) {
    if (document.getElementById("releases")) notify(String(error), true);
  } finally {
    openingRelease = false;
    updateReleaseButton();
  }
}

function freezeSettings(value: boolean) {
  frozen = value;
  for (const el of app.querySelectorAll<HTMLElement>("nav, main > :not(#update, h1)")) el.inert = value;
}

function renderUpdate() {
  const slot = document.getElementById("update")!;
  const phase = update?.phase;
  if (!state!.config.check_for_updates) {
    latest = "";
    if (update) delete update.token;
  }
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
  } else if (update && !["managed", "offer", "unavailable"].includes(update.phase)) {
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
  if (openingRelease) updateReleaseButton();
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
      latest = "";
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
  if (!token || !state?.config.check_for_updates) return;
  update = { phase: "checking" };
  renderUpdate();
  try {
    await invoke("start_update", { token });
  } catch (error) {
    return followUpdate({ phase: "error", message: String(error) });
  }
  await pollUpdate();
}

async function checkForUpdates() {
  const version = await invoke<string | null>("check_for_updates");
  if (!version || !state?.config.check_for_updates) return;
  const status = await invoke<UpdateStatus | null>("update_status");
  if (!state?.config.check_for_updates) return;
  latest = version;
  if (status && !["offer", "unavailable", "managed"].includes(status.phase)) return followUpdate(status);
  update = status;
  renderUpdate();
}

async function start() {
  state = await invoke<AppState>("get_state");
  const status = await invoke<UpdateStatus | null>("update_status")
    .catch(error => ({ phase: "error", message: String(error) }));
  managed = !!status;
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
      const drafts = main.querySelectorAll<HTMLFormElement>("#pack, main > #word");
      clearPersonal();
      render();
      for (const form of drafts) {
        if (form.id === "word") document.getElementById("update")?.after(form);
        else document.getElementById(form.id)?.replaceWith(form);
      }
    }
  });
  window.setInterval(refresh, 3000);
  const notice = sessionStorage.getItem("notice");
  sessionStorage.removeItem("notice");
  if (notice) notify(notice);
  if (status && !["managed", "offer", "unavailable"].includes(status.phase)) return followUpdate(status);
  const c = state.config;
  if (c.check_for_updates) void checkForUpdates().catch(error => console.warn("更新を確認できません。", error));
  if (c.auto_update_dicts && c.dict_packs.some(pack => pack.enabled)) {
    notify("オンライン辞書を更新しています…");
    await run(async () => {
      if (await updateState("update_all_dict_packs")) notify("辞書を更新しました");
    });
  }
}

async function lockSettings(error: unknown) {
  if (managed) void invoke("discard_update_offer").catch(() => {});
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
