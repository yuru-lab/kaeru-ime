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

interface CompoundSuggestion {
  reading: string;
  surface: string;
  count: number;
  last_seen_unix: number;
}

interface DictPackSource {
  name: string;
  url: string;
  enabled: boolean;
  entry_count: number;
  last_updated_unix: number;
}

interface HistoryEntry {
  reading: string;
  surface: string;
  count: number;
  last_used_unix: number;
}

interface LocalStats {
  version: number;
  conversions: number;
  commits: number;
  ai_reranks: number;
  total_response_us: number;
  response_samples: number;
  ai_total_us: number;
  ai_samples: number;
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

const DEFAULT_REWRITERS: RewriterConfig = {
  date_weekday: true,
  calc: true,
  number_format: true,
  symbols: true,
  unix_epoch: false,
  uuid: false,
  base_convert: false,
};

interface UserConfig {
  prediction_enabled: boolean;
  prediction_ai_rerank: boolean;
  prediction_limit: number;
  prediction_debounce_ms: number;
  learning_history_enabled: boolean;
  history_limit: number;
  ai_rerank_enabled: boolean;
  active_model: string;
  live_conversion_enabled: boolean;
  inline_prediction_enabled?: boolean;
  inline_prediction_style?: "chip" | "ghost" | string;
  zero_query_prediction_enabled?: boolean;
  auto_ascii_enabled?: boolean;
  show_candidates_on_second_space?: boolean;
  gpu_offload: boolean;
  v2_threads: number;
  toggle_ascii_key: boolean;
  theme: string;
  auto_update_dicts: boolean;
  dict_packs: DictPackSource[];
  suggest_compounds: boolean;
  suggestion_limit: number;
  notify_compound_suggestions: boolean;
  extra_dictionaries: string[];
  active_style_preset: string;
  style_profiles: StyleProfile[];
  style_rules: StyleRule[];
  candidate_cost_cutoff: number;
  max_candidates: number;
  user_dictionary: UserDictEntry[];
  rewriters?: RewriterConfig;
}

interface InstalledAssetInfo {
  name: string;
  license: string;
  installed: boolean;
  detail: string;
}

interface AppState {
  config_path: string;
  config: UserConfig;
  suggestions: CompoundSuggestion[];
  preset_rules: StyleRule[];
  history_count: number;
  history_entries: HistoryEntry[];
  stats: LocalStats;
  avg_response_ms: number;
  avg_ai_ms: number;
  installed_assets: InstalledAssetInfo[];
}

type TabId = "ai" | "dict" | "style" | "history" | "settings";

const DICT_PAGE_SIZE = 10;
const HISTORY_PAGE_SIZE = 12;

let state: AppState | null = null;
let currentTab: TabId = "ai";
let dictFilter = "";
let dictPage = 1;
let historyFilter = "";
let historyPage = 1;
let styleMode: "idle" | "creating" | "renaming" = "idle";
let editingRuleIdx: number | null = null;
let toastTimer: number | null = null;
let autoCheckedOnce = false;

function esc(s: string): string {
  return String(s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" }[c] || c));
}

function showToast(msg: string) {
  const el = document.getElementById("toast");
  if (!el) return;
  el.textContent = msg;
  el.classList.add("show");
  if (toastTimer) window.clearTimeout(toastTimer);
  toastTimer = window.setTimeout(() => el.classList.remove("show"), 2200);
}

function modelDescription(id: string): string {
  switch (id) {
    case "kaeru_large":
    case "kaeru_tonosama":
      return "Kaeru Large ★★★（最高精度・標準 / 約67MB）";
    case "kaeru_medium":
    case "kaeru_amagaeru":
      return "Kaeru Medium ★★☆（高速バランス / 約35–40MB）";
    case "kaeru_small":
    case "kaeru_otama":
      return "Kaeru Small ★☆☆（超軽量・最速 / 約22–24MB）";
    case "none":
      return "AI オフ（辞書変換のみ）";
    default:
      return "Kaeru Large ★★★（最高精度・標準 / 約67MB）";
  }
}

function modelShortName(id: string): string {
  switch (id) {
    case "kaeru_large":
    case "kaeru_tonosama":
      return "Kaeru Large";
    case "kaeru_medium":
    case "kaeru_amagaeru":
      return "Kaeru Medium";
    case "kaeru_small":
    case "kaeru_otama":
      return "Kaeru Small";
    case "none":
      return "AI オフ（辞書変換のみ）";
    default:
      return "Kaeru Large";
  }
}

function cutoffLabel(val: number): string {
  if (val <= 0) return "オフ";
  if (val <= 2800) return "強め";
  if (val <= 4000) return "標準";
  return "弱め";
}

function debounceLabel(ms: number): string {
  if (ms <= 250) return `${ms} ms（速め）`;
  if (ms <= 600) return `${ms} ms（標準）`;
  return `${ms} ms（ゆっくり）`;
}

function formatUnix(ts: number): string {
  if (!ts) return "未取得";
  const d = new Date(ts * 1000);
  return `${d.getMonth() + 1}/${d.getDate()} ${String(d.getHours()).padStart(2, "0")}:${String(d.getMinutes()).padStart(2, "0")}`;
}

function toggleSwitch(attr: string, checked: boolean): string {
  return `<label class="switch"><input type="checkbox" ${attr} ${checked ? "checked" : ""}><span class="track"></span></label>`;
}

async function loadState() {
  state = await invoke<AppState>("get_state");
  document.documentElement.setAttribute("data-theme", state.config.theme || "system");
  render();

  if (!autoCheckedOnce && state.config.auto_update_dicts) {
    autoCheckedOnce = true;
    for (let i = 0; i < state.config.dict_packs.length; i++) {
      if (state.config.dict_packs[i].enabled) {
        try {
          state = await invoke<AppState>("update_dict_pack", { index: i });
          render();
        } catch {
          // Silent on background auto-check
        }
      }
    }
  }
}

async function refreshLiveState(force = false) {
  if (!state) return;
  try {
    const fresh = await invoke<AppState>("get_state");
    const sugChanged = JSON.stringify(fresh.suggestions) !== JSON.stringify(state.suggestions);
    const dictChanged =
      JSON.stringify(fresh.config.user_dictionary) !== JSON.stringify(state.config.user_dictionary);
    const histChanged =
      fresh.history_count !== state.history_count ||
      JSON.stringify(fresh.history_entries) !== JSON.stringify(state.history_entries);
    const statsChanged = JSON.stringify(fresh.stats) !== JSON.stringify(state.stats);
    if (!force && !sugChanged && !dictChanged && !histChanged && !statsChanged) return;
    const active = document.activeElement;
    const isEditing =
      active instanceof HTMLInputElement ||
      active instanceof HTMLTextAreaElement ||
      active instanceof HTMLSelectElement;
    state = fresh;
    if (force || !isEditing) {
      render();
    } else {
      const badge = document.querySelector<HTMLElement>('[data-tab="dict"] .pill');
      if (badge) {
        badge.textContent = String(fresh.suggestions.length);
      }
    }
  } catch {
    // Ignore transient poll errors
  }
}

async function saveConfig(msg = "保存しました") {
  if (!state) return;
  state = await invoke<AppState>("save_config", { config: state.config });
  document.documentElement.setAttribute("data-theme", state.config.theme || "system");
  render();
  showToast(msg);
}

function renderTabContent(s: AppState): string {
  const c = s.config;

  if (currentTab === "ai") {
    return `
      <h1>変換・AI</h1>
      <div class="card">
        <div class="toggle-row" style="padding-top:0;">
          <div class="t">変換 AI モデル</div>
          <select id="active_model" style="min-width: 300px;">
            <option value="kaeru_large" ${c.active_model === "kaeru_large" || c.active_model === "kaeru_tonosama" || c.active_model === "kaeru_v2" ? "selected" : ""}>${modelDescription("kaeru_large")}</option>
            <option value="kaeru_medium" ${c.active_model === "kaeru_medium" || c.active_model === "kaeru_amagaeru" ? "selected" : ""}>${modelDescription("kaeru_medium")}</option>
            <option value="kaeru_small" ${c.active_model === "kaeru_small" || c.active_model === "kaeru_otama" ? "selected" : ""}>${modelDescription("kaeru_small")}</option>
            <option value="none" ${c.active_model === "none" ? "selected" : ""}>${modelDescription("none")}</option>
          </select>
        </div>
        <div class="toggle-row">
          <div class="t">候補ウィンドウ表示</div>
          <select id="selCandPopupMode" style="min-width: 220px;">
            <option value="second" ${c.show_candidates_on_second_space !== false ? "selected" : ""}>2回目の変換で表示（標準）</option>
            <option value="first" ${c.show_candidates_on_second_space === false ? "selected" : ""}>1回目の変換ですぐ表示</option>
          </select>
        </div>
        <div class="toggle-row">
          <div class="t">AI 変換</div>
          ${toggleSwitch('id="chkAiAll"', c.ai_rerank_enabled)}
        </div>
        <div class="toggle-row">
          <div class="t">ライブ変換（入力中に自動変換）</div>
          ${toggleSwitch('data-bool="live_conversion_enabled"', !!c.live_conversion_enabled)}
        </div>
        <div class="toggle-row">
          <div class="t">GPU オフロード（任意・GPU版 libllama 導入時）</div>
          ${toggleSwitch('id="chkGpuOffload"', !!c.gpu_offload)}
        </div>
        <div class="toggle-row">
          <div class="t">CPU スレッド数（省電力 / 速度バランス）</div>
          <select id="selV2Threads" style="min-width: 190px;">
            <option value="1" ${(c.v2_threads || 4) === 1 ? "selected" : ""}>1 コア（省電力）</option>
            <option value="2" ${(c.v2_threads || 4) === 2 ? "selected" : ""}>2 コア（バランス）</option>
            <option value="4" ${(c.v2_threads || 4) >= 4 ? "selected" : ""}>4 コア（最高速・既定）</option>
          </select>
        </div>
        <div class="toggle-row">
          <div class="t">予測変換</div>
          ${toggleSwitch('data-bool="prediction_enabled"', c.prediction_enabled)}
        </div>
        <div class="toggle-row">
          <div class="t">Tab インライン予測（Tab一発で予測確定）</div>
          ${toggleSwitch('data-bool="inline_prediction_enabled"', c.inline_prediction_enabled !== false)}
        </div>
        <div class="toggle-row">
          <div class="t">確定直後の次語句予測（ゼロクエリ）</div>
          ${toggleSwitch('data-bool="zero_query_prediction_enabled"', c.zero_query_prediction_enabled !== false)}
        </div>
        <div class="toggle-row">
          <div class="t">大文字・URL入力時の自動一時英数（Shift+英字 / https:// / ./ 等）</div>
          ${toggleSwitch('data-bool="auto_ascii_enabled"', c.auto_ascii_enabled !== false)}
        </div>
        <div class="toggle-row">
          <div>
            <div class="t">インライン予測の表示スタイル</div>
            <div class="desc">※ Preedit グレー表示は、アプリやエディタにより文字色が反映されない場合があります</div>
          </div>
          <select id="selInlinePredStyle" style="min-width: 240px;">
            <option value="chip" ${c.inline_prediction_style !== "ghost" ? "selected" : ""}>1行ミニマルチップ（標準・推奨）</option>
            <option value="ghost" ${c.inline_prediction_style === "ghost" ? "selected" : ""}>Preedit グレー表示（実験的・一部アプリ非対応）</option>
          </select>
        </div>
        <div class="toggle-row">
          <div class="t">辞書登録の自動提案</div>
          ${toggleSwitch('data-bool="suggest_compounds"', c.suggest_compounds)}
        </div>
        <div class="toggle-row">
          <div class="t">履歴</div>
          ${toggleSwitch('data-bool="learning_history_enabled"', c.learning_history_enabled !== false)}
        </div>
      </div>
      <div class="card">
        <h2>Advanced</h2>
        <div class="slider-row">
          <div class="t">当て字フィルタ</div>
          <div class="slider-ctrl">
            <input type="range" id="sl_cutoff" min="0" max="5400" step="200" value="${c.candidate_cost_cutoff}">
            <span class="slider-val" id="val_cutoff">${cutoffLabel(c.candidate_cost_cutoff)}</span>
          </div>
        </div>
        <div class="slider-row">
          <div class="t">AI 反映範囲</div>
          <div class="slider-ctrl">
            <input type="range" id="sl_maxc" min="4" max="32" step="2" value="${Math.min(32, Math.max(4, c.max_candidates))}">
            <span class="slider-val" id="val_maxc">上位 ${c.max_candidates} 件</span>
          </div>
        </div>
        <div class="slider-row">
          <div class="t">候補表示の待ち時間</div>
          <div class="slider-ctrl">
            <input type="range" id="sl_debounce" min="150" max="1200" step="50" value="${Math.min(1200, Math.max(150, c.prediction_debounce_ms))}">
            <span class="slider-val" id="val_debounce">${debounceLabel(c.prediction_debounce_ms)}</span>
          </div>
        </div>
        <div class="slider-row">
          <div class="t">登録候補の上限</div>
          <div class="slider-ctrl">
            <input type="range" id="sl_suglimit" min="5" max="50" step="5" value="${Math.min(50, Math.max(5, c.suggestion_limit || 20))}">
            <span class="slider-val" id="val_suglimit">${c.suggestion_limit || 20} 件</span>
          </div>
        </div>
        <div class="slider-row">
          <div class="t">履歴の上限</div>
          <div class="slider-ctrl">
            <input type="range" id="sl_histlimit" min="100" max="5000" step="100" value="${Math.min(5000, Math.max(100, c.history_limit || 1000))}">
            <span class="slider-val" id="val_histlimit">${(c.history_limit || 1000).toLocaleString()} 件</span>
          </div>
        </div>
      </div>
    `;
  }

  if (currentTab === "dict") {
    const filtered = c.user_dictionary
      .map((e, idx) => ({ ...e, idx }))
      .filter((e) => !dictFilter || e.reading.includes(dictFilter) || e.surface.includes(dictFilter));
    const totalPages = Math.max(1, Math.ceil(filtered.length / DICT_PAGE_SIZE));
    dictPage = Math.min(Math.max(1, dictPage), totalPages);
    const pageStart = (dictPage - 1) * DICT_PAGE_SIZE;
    const pageItems = filtered.slice(pageStart, pageStart + DICT_PAGE_SIZE);

    const sugCard = s.suggestions.length
      ? `<div class="card">
          <h2>登録候補 <span class="pill">${s.suggestions.length}</span></h2>
          <table><thead><tr><th>よみ</th><th>表記</th><th>回数</th><th class="actions"></th></tr></thead><tbody>
            ${s.suggestions
              .map(
                (x, i) => `<tr>
                  <td><input type="text" id="sug-r-${i}" value="${esc(x.reading)}" style="width:130px"></td>
                  <td><input type="text" id="sug-s-${i}" value="${esc(x.surface)}" style="width:130px"></td>
                  <td>${x.count}</td>
                  <td class="actions">
                    <button class="btn" data-approve="${i}">登録</button>
                    <button class="btn-sec" data-dismiss="${i}">閉じる</button>
                  </td>
                </tr>`
              )
              .join("")}
          </tbody></table>
        </div>`
      : "";

    const packsHtml = (c.dict_packs || [])
      .map(
        (p, i) => `<tr>
          <td>${toggleSwitch(`data-pack-enabled="${i}"`, p.enabled)}</td>
          <td><b>${esc(p.name)}</b><div style="font-size:0.75rem;color:var(--muted);word-break:break-all;">${esc(p.url)}</div></td>
          <td style="white-space:nowrap;">${p.entry_count ? `${p.entry_count} 語` : "未取得"}<div style="font-size:0.75rem;color:var(--muted);">${formatUnix(p.last_updated_unix)}</div></td>
          <td class="actions">
            <div class="menu-wrap">
              <button class="icon-btn" data-pack-menu="${i}" aria-label="操作" title="操作">⋯</button>
              <div class="row-menu" id="pack-menu-${i}">
                <button data-update-pack="${i}">更新</button>
                <div class="menu-sep"></div>
                <button class="danger" data-del-pack="${i}">削除</button>
              </div>
            </div>
          </td>
        </tr>`
      )
      .join("");

    const pagerHtml =
      totalPages > 1
        ? `<div class="pager">
            <span>${pageStart + 1}–${pageStart + pageItems.length} / ${filtered.length} 語</span>
            <div class="pager-btns">
              <button id="btnDictPrev" ${dictPage <= 1 ? "disabled" : ""}>‹ 前へ</button>
              <span>${dictPage} / ${totalPages}</span>
              <button id="btnDictNext" ${dictPage >= totalPages ? "disabled" : ""}>次へ ›</button>
            </div>
          </div>`
        : "";

    const installedAssets = s.installed_assets || [];
    const installedCard = installedAssets.length
      ? `<div class="card">
          <div class="card-head">
            <h2>標準辞書・データ <span class="pill">${installedAssets.filter((a) => a.installed).length} / ${installedAssets.length}</span></h2>
          </div>
          <table><thead><tr><th>辞書・データ</th><th>ライセンス</th><th class="actions">状態</th></tr></thead><tbody>
            ${installedAssets
              .map(
                (a) => `<tr>
                  <td><b>${esc(a.name)}</b></td>
                  <td style="color:var(--muted);white-space:nowrap;">${esc(a.license)}</td>
                  <td class="actions" style="color:${a.installed ? "var(--accent)" : "var(--muted)"};font-weight:600;">${esc(a.detail)}</td>
                </tr>`
              )
              .join("")}
          </tbody></table>
        </div>`
      : "";

    return `
      <h1>辞書</h1>
      ${sugCard}
      ${installedCard}
      <div class="card">
        <div class="card-head">
          <h2>ユーザー辞書 <span class="pill">${c.user_dictionary.length} 語</span></h2>
          <div class="card-head-actions">
            <input type="file" id="tsvFileInput" accept=".txt,.tsv,.csv,text/plain,text/csv,text/tab-separated-values" style="display:none">
            <button class="btn-ghost" id="btnImportFile">インポート</button>
            <button class="btn-ghost" id="btnExportTsv">エクスポート</button>
          </div>
        </div>
        <div class="row">
          <input type="text" id="newReading" placeholder="よみ（例: かえる）" style="width:160px">
          <input type="text" id="newSurface" placeholder="表記（例: Kaeru IME）" style="width:170px">
          <button class="btn" id="btnAddDict">追加</button>
          <input type="text" id="dictSearch" value="${esc(dictFilter)}" placeholder="検索..." style="margin-left:auto;width:170px">
        </div>
        <div class="dict-table">
          <table><thead><tr><th>よみ</th><th>表記</th><th class="actions">${filtered.length} / ${c.user_dictionary.length} 語</th></tr></thead><tbody>
            ${
              pageItems.length
                ? pageItems
                    .map(
                      (e) => `<tr><td>${esc(e.reading)}</td><td><b>${esc(e.surface)}</b></td>
                      <td class="actions"><button class="btn-del" data-del-dict="${e.idx}">削除</button></td></tr>`
                    )
                    .join("")
                : `<tr><td colspan="3" style="color:var(--muted);text-align:center;padding:16px;">該当する単語はありません</td></tr>`
            }
          </tbody></table>
        </div>
        ${pagerHtml}
      </div>
      <div class="card">
        <div class="card-head">
          <h2>オンライン辞書パック</h2>
          ${
            (c.dict_packs || []).length
              ? `<button class="btn-sec" id="btnUpdateAllPacks">↻ すべて更新</button>`
              : ""
          }
        </div>
        <div class="toggle-row" style="padding-top:0;">
          <div class="t">起動時の自動更新</div>
          ${toggleSwitch('data-bool="auto_update_dicts"', c.auto_update_dicts)}
        </div>
        ${
          (c.dict_packs || []).length
            ? `<table><thead><tr><th style="width:52px;">有効</th><th>辞書パック</th><th>状態</th><th class="actions" style="width:42px;"></th></tr></thead><tbody>${packsHtml}</tbody></table>`
            : ""
        }
        <div class="row" style="margin-top:12px;margin-bottom:0;">
          <input type="text" id="packName" placeholder="パック名" style="width:160px">
          <input type="text" id="packUrl" placeholder="https://... (TSV / CSV)" style="flex:1">
          <button class="btn-sec" id="btnAddPack">追加</button>
        </div>
      </div>
    `;
  }

  if (currentTab === "style") {
    const profiles = c.style_profiles || [];
    const activeProfile =
      c.active_style_preset !== "none"
        ? profiles.find((p) => p.id === c.active_style_preset) || null
        : null;
    const activeRules = activeProfile ? activeProfile.rules : [];

    const styleInlineForm =
      styleMode === "creating"
        ? `<div class="row" style="margin-top:12px;margin-bottom:0;">
            <input type="text" id="newStyleName" placeholder="新しいスタイル名（例: ブログ）" style="flex:1">
            <button class="btn" id="btnCreateStyleConfirm">作成</button>
            <button class="btn-ghost" id="btnStyleFormCancel">キャンセル</button>
          </div>`
        : styleMode === "renaming" && activeProfile
        ? `<div class="row" style="margin-top:12px;margin-bottom:0;">
            <input type="text" id="renameStyleName" value="${esc(activeProfile.name)}" style="flex:1">
            <button class="btn" id="btnRenameStyleConfirm">保存</button>
            <button class="btn-ghost" id="btnStyleFormCancel">キャンセル</button>
          </div>`
        : "";

    const rulesRowsHtml = activeRules.length
      ? activeRules
          .map((r, i) =>
            editingRuleIdx === i
              ? `<tr>
                  <td><input type="text" id="editRuleFrom" value="${esc(r.from)}" style="width:100%"></td>
                  <td><input type="text" id="editRuleTo" value="${esc(r.to)}" style="width:100%"></td>
                  <td><input type="text" id="editRuleNote" value="${esc(r.note || "")}" style="width:100%"></td>
                  <td class="actions">
                    <button class="btn" id="btnSaveRuleEdit" data-idx="${i}">保存</button>
                    <button class="btn-ghost" id="btnCancelRuleEdit">戻る</button>
                  </td>
                </tr>`
              : `<tr>
                  <td>${esc(r.from)}</td>
                  <td><b>${esc(r.to)}</b></td>
                  <td style="color:var(--muted);">${esc(r.note || "")}</td>
                  <td class="actions">
                    <button class="btn-ghost" data-edit-rule="${i}">編集</button>
                    <button class="btn-del" data-del-rule="${i}">削除</button>
                  </td>
                </tr>`
          )
          .join("")
      : `<tr><td colspan="4" style="color:var(--muted);text-align:center;padding:14px;">ルールはまだありません</td></tr>`;

    return `
      <h1>表記統一</h1>
      <div class="card">
        <div class="toggle-row" style="padding-top:0;">
          <div class="t">文章スタイル</div>
          <div class="row" style="margin:0;">
            <select id="stylePreset" style="min-width: 190px;">
              <option value="none" ${c.active_style_preset === "none" ? "selected" : ""}>オフ</option>
              ${profiles
                .map(
                  (p) =>
                    `<option value="${esc(p.id)}" ${c.active_style_preset === p.id ? "selected" : ""}>${esc(p.name)}</option>`
                )
                .join("")}
            </select>
            <button class="btn-ghost" id="btnNewStyle">＋ 新規</button>
            ${
              activeProfile
                ? `<div class="menu-wrap">
                    <button class="icon-btn" id="btnStyleMenu" aria-label="スタイル操作" title="スタイル操作">⋯</button>
                    <div class="row-menu" id="style-menu">
                      <button id="btnRenameStyle">名前変更</button>
                      <div class="menu-sep"></div>
                      <button class="danger" id="btnDeleteStyle">削除</button>
                    </div>
                  </div>`
                : ""
            }
          </div>
        </div>
        ${styleInlineForm}
      </div>
      ${
        activeProfile
          ? `<div class="card">
              <div class="card-head">
                <h2>${esc(activeProfile.name)} のルール <span class="pill">${activeRules.length} 件</span></h2>
              </div>
              <div class="rule-form">
                <input type="text" id="ruleFrom" placeholder="変換前（例: 聖龍）">
                <span>→</span>
                <input type="text" id="ruleTo" placeholder="変換後（例: 聖竜）">
                <input type="text" id="ruleNote" placeholder="メモ（任意）">
                <button class="btn" id="btnAddRule">追加</button>
              </div>
              <table><thead><tr><th>変換前</th><th>変換後</th><th>メモ</th><th class="actions"></th></tr></thead><tbody>
                ${rulesRowsHtml}
              </tbody></table>
            </div>`
          : ""
      }
    `;
  }

  if (currentTab === "history") {
    const entries = s.history_entries || [];
    const filtered = entries
      .map((e, idx) => ({ ...e, idx }))
      .filter((e) => !historyFilter || e.reading.includes(historyFilter) || e.surface.includes(historyFilter));
    const totalPages = Math.max(1, Math.ceil(filtered.length / HISTORY_PAGE_SIZE));
    historyPage = Math.min(Math.max(1, historyPage), totalPages);
    const pageStart = (historyPage - 1) * HISTORY_PAGE_SIZE;
    const pageItems = filtered.slice(pageStart, pageStart + HISTORY_PAGE_SIZE);

    const pagerHtml =
      totalPages > 1
        ? `<div class="pager">
            <span>${pageStart + 1}–${pageStart + pageItems.length} / ${filtered.length} 件</span>
            <div class="pager-btns">
              <button id="btnHistPrev" ${historyPage <= 1 ? "disabled" : ""}>‹ 前へ</button>
              <span>${historyPage} / ${totalPages}</span>
              <button id="btnHistNext" ${historyPage >= totalPages ? "disabled" : ""}>次へ ›</button>
            </div>
          </div>`
        : "";

    return `
      <h1>履歴</h1>
      <div class="card">
        <div class="card-head">
          <h2>学習履歴 <span class="pill">${entries.length.toLocaleString()} / ${(c.history_limit || 1000).toLocaleString()} 件</span></h2>
          <div class="card-head-actions">
            <button class="btn-del" id="btnClearHistory" ${entries.length === 0 ? "disabled" : ""}>すべてクリア</button>
          </div>
        </div>
        <div class="row">
          <input type="text" id="historySearch" value="${esc(historyFilter)}" placeholder="検索..." style="width:220px">
          ${
            c.learning_history_enabled === false
              ? `<span style="font-size:0.82rem;color:var(--muted);margin-left:auto;">履歴の学習はオフです</span>`
              : ""
          }
        </div>
        <div class="dict-table">
          <table><thead><tr><th>よみ</th><th>表記</th><th style="width:72px;">回数</th><th class="actions">${filtered.length} / ${entries.length} 件</th></tr></thead><tbody>
            ${
              pageItems.length
                ? pageItems
                    .map(
                      (e) => `<tr>
                        <td>${esc(e.reading)}</td>
                        <td><b>${esc(e.surface)}</b></td>
                        <td style="color:var(--muted);">${e.count}</td>
                        <td class="actions"><button class="btn-del" data-del-history="${e.idx}">削除</button></td>
                      </tr>`
                    )
                    .join("")
                : `<tr><td colspan="4" style="color:var(--muted);text-align:center;padding:16px;">学習履歴はありません</td></tr>`
            }
          </tbody></table>
        </div>
        ${pagerHtml}
      </div>
    `;
  }

  const rw: RewriterConfig = { ...DEFAULT_REWRITERS, ...(c.rewriters || {}) };
  return `
    <h1>設定</h1>
    <div class="card">
      <div class="toggle-row" style="padding-top:0;">
        <div class="t">かな／英数キー切替</div>
        ${toggleSwitch('data-bool="toggle_ascii_key"', c.toggle_ascii_key)}
      </div>
      <div class="toggle-row">
        <div class="t">デスクトップ通知</div>
        ${toggleSwitch('data-bool="notify_compound_suggestions"', c.notify_compound_suggestions)}
      </div>
      <div class="toggle-row">
        <div class="t">テーマ</div>
        <select id="themeSelect">
          <option value="system" ${c.theme === "system" ? "selected" : ""}>システム</option>
          <option value="light" ${c.theme === "light" ? "selected" : ""}>ライト</option>
          <option value="dark" ${c.theme === "dark" ? "selected" : ""}>ダーク</option>
        </select>
      </div>
    </div>
    <div class="card">
      <h2>変換プラグイン（個別 ON / OFF）</h2>
      <div class="desc" style="margin-bottom:10px;">日付・計算・記号・開発者向けユーティリティを機能ごとに切り替えられます（すべて 0.1ms・ハルシネーションなし）。</div>
      <div class="toggle-row" style="padding-top:0;">
        <div>
          <div class="t">日付・曜日自動算出</div>
          <div class="desc">きょう / らいしゅうのもくようび / 12/25 → 12月25日(金)</div>
        </div>
        ${toggleSwitch('data-rewriter="date_weekday"', rw.date_weekday)}
      </div>
      <div class="toggle-row">
        <div>
          <div class="t">計算・税・割引・割り勘</div>
          <div class="desc">ぜいこみ1280 / 20%びき3980 / わりかん12500/4 / 1280*1.1=</div>
        </div>
        ${toggleSwitch('data-rewriter="calc"', rw.calc)}
      </div>
      <div class="toggle-row">
        <div>
          <div class="t">数値フォーマット・和暦</div>
          <div class="desc">1250000 → 1,250,000・125万 / 2026 → 令和8年</div>
        </div>
        ${toggleSwitch('data-rewriter="number_format"', rw.number_format)}
      </div>
      <div class="toggle-row">
        <div>
          <div class="t">記号テーブル</div>
          <div class="desc">きごう / ぎりしゃ / すうがく / たんい / けいせん / やじるし</div>
        </div>
        ${toggleSwitch('data-rewriter="symbols"', rw.symbols)}
      </div>
      <div class="toggle-row">
        <div>
          <div class="t">Unix Epoch 双方向変換（開発者向け）</div>
          <div class="desc">えぽっく / 10・13桁の数字 ↔ JST・ISO8601</div>
        </div>
        ${toggleSwitch('data-rewriter="unix_epoch"', rw.unix_epoch)}
      </div>
      <div class="toggle-row">
        <div>
          <div class="t">UUID 自動生成（開発者向け）</div>
          <div class="desc">ゆーゆーあいでぃー / uuid → UUID v7・v4</div>
        </div>
        ${toggleSwitch('data-rewriter="uuid"', rw.uuid)}
      </div>
      <div class="toggle-row">
        <div>
          <div class="t">16進・2進数変換（開発者向け）</div>
          <div class="desc">0xff ↔ 255 / 0b101010 ↔ 42</div>
        </div>
        ${toggleSwitch('data-rewriter="base_convert"', rw.base_convert)}
      </div>
    </div>
    <div class="card">
      <div class="card-head">
        <h2>ローカル統計</h2>
        <button class="btn-ghost" id="btnResetStats">リセット</button>
      </div>
      <div class="desc" style="margin-bottom:12px;">入力テキストは一切保存せず、変換回数や応答時間などの数値カウンタのみをローカルに記録します。</div>
      <div class="grid-2">
        <div class="stat">
          <div class="k">変換回数</div>
          <div class="v">${(s.stats?.conversions ?? 0).toLocaleString()} 回</div>
        </div>
        <div class="stat">
          <div class="k">確定回数</div>
          <div class="v">${(s.stats?.commits ?? 0).toLocaleString()} 回</div>
        </div>
        <div class="stat">
          <div class="k">AI リランク回数</div>
          <div class="v">${(s.stats?.ai_reranks ?? 0).toLocaleString()} 回</div>
        </div>
        <div class="stat">
          <div class="k">平均応答時間</div>
          <div class="v">${(s.stats?.response_samples ?? 0) > 0 ? `${(s.avg_response_ms ?? 0).toFixed(1)} ms` : "—"}</div>
        </div>
      </div>
    </div>
    <div class="card">
      <h2>ショートカット</h2>
      <table><tbody>
        <tr><td><span class="kbd">半角/全角</span> / <span class="kbd">Alt+\`</span></td><td>かな ⇔ 半角英数</td></tr>
        <tr><td><span class="kbd">Tab</span> / <span class="kbd">Shift+Tab</span></td><td>候補移動</td></tr>
        <tr><td><span class="kbd">←</span> <span class="kbd">→</span> / <span class="kbd">Shift+← →</span></td><td>文節移動・伸縮</td></tr>
      </tbody></table>
    </div>
    <div class="foot-note">設定ファイル: <code>${esc(s.config_path)}</code></div>
  `;
}

function render() {
  if (!state) return;
  const s = state;
  const app = document.getElementById("app")!;
  app.innerHTML = `
    <div class="layout">
      <aside class="sidebar">
        <div class="brand"><img src="/icon.png" class="brand-icon" alt=""><span>Kaeru IME</span></div>
        <button class="nav-btn ${currentTab === "ai" ? "active" : ""}" data-tab="ai">変換・AI</button>
        <button class="nav-btn ${currentTab === "dict" ? "active" : ""}" data-tab="dict">
          <span>辞書</span>
          ${s.suggestions.length ? `<span class="pill">${s.suggestions.length}</span>` : ""}
        </button>
        <button class="nav-btn ${currentTab === "style" ? "active" : ""}" data-tab="style">表記統一</button>
        <button class="nav-btn ${currentTab === "history" ? "active" : ""}" data-tab="history">履歴</button>
        <button class="nav-btn ${currentTab === "settings" ? "active" : ""}" data-tab="settings">設定</button>
        <div class="sidebar-foot">Kaeru IME</div>
      </aside>
      <main class="content">${renderTabContent(s)}</main>
    </div>
    <div class="toast" id="toast"></div>
  `;

  app.querySelectorAll<HTMLButtonElement>("[data-tab]").forEach((btn) => {
    btn.onclick = () => {
      currentTab = btn.dataset.tab as TabId;
      render();
      if (currentTab === "dict" || currentTab === "history" || currentTab === "settings") {
        void refreshLiveState(true);
      }
    };
  });

  app.querySelectorAll<HTMLInputElement>("[data-bool]").forEach((chk) => {
    chk.onchange = () => {
      if (!state) return;
      const key = chk.dataset.bool as keyof UserConfig;
      (state.config as unknown as Record<string, unknown>)[key] = chk.checked;
      void saveConfig();
    };
  });

  app.querySelectorAll<HTMLInputElement>("[data-rewriter]").forEach((chk) => {
    chk.onchange = () => {
      if (!state) return;
      const key = chk.dataset.rewriter as keyof RewriterConfig;
      const cur: RewriterConfig = { ...DEFAULT_REWRITERS, ...(state.config.rewriters || {}) };
      cur[key] = chk.checked;
      state.config.rewriters = cur;
      void saveConfig("変換プラグイン設定を保存しました");
    };
  });

  app.querySelectorAll<HTMLInputElement>("[data-pack-enabled]").forEach((chk) => {
    chk.onchange = () => {
      if (!state) return;
      const idx = parseInt(chk.dataset.packEnabled!, 10);
      if (state.config.dict_packs[idx]) {
        state.config.dict_packs[idx].enabled = chk.checked;
        void saveConfig(chk.checked ? "辞書パックを有効にしました" : "辞書パックを無効にしました");
      }
    };
  });

  const bindSlider = (id: string, valId: string, fmt: (n: number) => string, apply: (n: number) => void) => {
    const el = document.getElementById(id) as HTMLInputElement | null;
    const valEl = document.getElementById(valId);
    if (!el) return;
    el.oninput = () => {
      const n = parseInt(el.value, 10);
      if (valEl) valEl.textContent = fmt(n);
    };
    el.onchange = () => {
      const n = parseInt(el.value, 10);
      apply(n);
      void saveConfig();
    };
  };
  document.getElementById("chkAiAll")?.addEventListener("change", (ev) => {
    if (!state) return;
    const on = (ev.target as HTMLInputElement).checked;
    state.config.ai_rerank_enabled = on;
    state.config.prediction_ai_rerank = on;
    void saveConfig();
  });
  document.getElementById("chkGpuOffload")?.addEventListener("change", async (ev) => {
    if (!state) return;
    state.config.gpu_offload = (ev.target as HTMLInputElement).checked;
    await saveConfig("GPU 設定を保存しました");
    if (state.config.active_model !== "none") {
      await invoke("restart_ibus_engine");
      showToast(state.config.gpu_offload ? "GPU オフロードを有効化しました" : "CPU モードに切り替えました");
    }
  });
  document.getElementById("selV2Threads")?.addEventListener("change", async (ev) => {
    if (!state) return;
    const t = Number((ev.target as HTMLSelectElement).value) || 4;
    state.config.v2_threads = t;
    await saveConfig(`CPU スレッド数を ${t} コアに保存しました`);
    if (state.config.active_model !== "none") {
      await invoke("restart_ibus_engine");
      showToast(`エンジンを ${t} コアで再起動しました`);
    }
  });

  bindSlider("sl_cutoff", "val_cutoff", cutoffLabel, (n) => {
    if (state) state.config.candidate_cost_cutoff = n;
  });
  bindSlider("sl_maxc", "val_maxc", (n) => `上位 ${n} 件`, (n) => {
    if (state) state.config.max_candidates = n;
  });
  bindSlider("sl_debounce", "val_debounce", debounceLabel, (n) => {
    if (state) state.config.prediction_debounce_ms = n;
  });
  bindSlider("sl_suglimit", "val_suglimit", (n) => `${n} 件`, (n) => {
    if (state) state.config.suggestion_limit = n;
  });
  bindSlider("sl_histlimit", "val_histlimit", (n) => `${n.toLocaleString()} 件`, (n) => {
    if (state) state.config.history_limit = n;
  });

  document.getElementById("selCandPopupMode")?.addEventListener("change", (ev) => {
    if (!state) return;
    const second = (ev.target as HTMLSelectElement).value !== "first";
    state.config.show_candidates_on_second_space = second;
    void saveConfig(
      second ? "2回目の変換で候補を表示します" : "1回目の変換で候補を表示します"
    );
  });

  document.getElementById("selInlinePredStyle")?.addEventListener("change", (ev) => {
    if (!state) return;
    const style = (ev.target as HTMLSelectElement).value === "ghost" ? "ghost" : "chip";
    state.config.inline_prediction_style = style;
    void saveConfig(
      style === "ghost"
        ? "実験的 Preedit グレー表示に切り替えました"
        : "1行ミニマルチップ表示（標準）に切り替えました"
    );
  });

  document.getElementById("active_model")?.addEventListener("change", async (ev) => {
    if (!state) return;
    const val = (ev.target as HTMLSelectElement).value;
    state.config.active_model = val;
    const aiOn = val !== "none";
    state.config.ai_rerank_enabled = aiOn;
    state.config.prediction_ai_rerank = aiOn;
    await saveConfig("変換エンジンを保存しました");
    await invoke("restart_ibus_engine");
    showToast(
      aiOn
        ? `AI モデルを「${modelShortName(val)}」に切り替えました`
        : "AI オフ（辞書変換のみ）に切り替えました"
    );
  });

  document.getElementById("btnAddDict")?.addEventListener("click", () => {
    if (!state) return;
    const r = (document.getElementById("newReading") as HTMLInputElement).value.trim();
    const sf = (document.getElementById("newSurface") as HTMLInputElement).value.trim();
    if (!r || !sf) return;
    if (!state.config.user_dictionary.some((e) => e.reading === r && e.surface === sf)) {
      state.config.user_dictionary.unshift({ reading: r, surface: sf });
    }
    void saveConfig(`「${r} → ${sf}」を登録しました`);
  });

  document.getElementById("btnImportFile")?.addEventListener("click", () => {
    (document.getElementById("tsvFileInput") as HTMLInputElement | null)?.click();
  });

  document.getElementById("tsvFileInput")?.addEventListener("change", async (ev) => {
    const file = (ev.target as HTMLInputElement).files?.[0];
    if (!file) return;
    const raw = await file.text();
    if (!raw.trim()) return;
    const added = await invoke<number>("import_tsv", { tsv: raw });
    await loadState();
    showToast(`${added} 件インポートしました`);
  });

  document.getElementById("btnExportTsv")?.addEventListener("click", async () => {
    const tsv = await invoke<string>("export_tsv");
    await navigator.clipboard.writeText(tsv);
    showToast("辞書をクリップボードにコピーしました");
  });

  document.getElementById("dictSearch")?.addEventListener("input", (ev) => {
    dictFilter = (ev.target as HTMLInputElement).value;
    dictPage = 1;
    render();
    const input = document.getElementById("dictSearch") as HTMLInputElement | null;
    input?.focus();
    input?.setSelectionRange(dictFilter.length, dictFilter.length);
  });

  document.getElementById("btnDictPrev")?.addEventListener("click", () => {
    if (dictPage > 1) {
      dictPage -= 1;
      render();
    }
  });

  document.getElementById("btnDictNext")?.addEventListener("click", () => {
    dictPage += 1;
    render();
  });

  app.querySelectorAll<HTMLButtonElement>("[data-del-dict]").forEach((btn) => {
    btn.onclick = () => {
      if (!state) return;
      state.config.user_dictionary.splice(parseInt(btn.dataset.delDict!, 10), 1);
      void saveConfig("削除しました");
    };
  });

  app.querySelectorAll<HTMLButtonElement>("[data-approve]").forEach((btn) => {
    btn.onclick = async () => {
      const i = parseInt(btn.dataset.approve!, 10);
      const r = (document.getElementById(`sug-r-${i}`) as HTMLInputElement).value.trim();
      const sf = (document.getElementById(`sug-s-${i}`) as HTMLInputElement).value.trim();
      if (!r || !sf) return;
      state = await invoke<AppState>("approve_suggestion", { index: i, reading: r, surface: sf });
      render();
      showToast(`「${r} → ${sf}」を登録しました`);
    };
  });

  app.querySelectorAll<HTMLButtonElement>("[data-dismiss]").forEach((btn) => {
    btn.onclick = async () => {
      const i = parseInt(btn.dataset.dismiss!, 10);
      state = await invoke<AppState>("dismiss_suggestion", { index: i });
      render();
    };
  });

  document.getElementById("btnAddPack")?.addEventListener("click", () => {
    if (!state) return;
    const name = (document.getElementById("packName") as HTMLInputElement).value.trim();
    const url = (document.getElementById("packUrl") as HTMLInputElement).value.trim();
    if (!name || !url.startsWith("https://")) {
      showToast("パック名と https:// の URL を入力してください");
      return;
    }
    state.config.dict_packs = state.config.dict_packs || [];
    state.config.dict_packs.push({ name, url, enabled: true, entry_count: 0, last_updated_unix: 0 });
    void saveConfig("辞書パックを追加しました");
  });

  document.getElementById("btnUpdateAllPacks")?.addEventListener("click", async () => {
    showToast("辞書パックを更新しています...");
    try {
      state = await invoke<AppState>("update_all_dict_packs");
      render();
      showToast("すべての辞書パックを更新しました");
    } catch (e) {
      showToast(String(e));
    }
  });

  app.querySelectorAll<HTMLButtonElement>("[data-pack-menu]").forEach((btn) => {
    btn.onclick = (ev) => {
      ev.stopPropagation();
      const target = document.getElementById(`pack-menu-${btn.dataset.packMenu}`);
      const wasOpen = target?.classList.contains("open");
      app.querySelectorAll(".row-menu.open").forEach((m) => m.classList.remove("open"));
      if (target && !wasOpen) target.classList.add("open");
    };
  });

  app.querySelectorAll<HTMLButtonElement>("[data-update-pack]").forEach((btn) => {
    btn.onclick = async () => {
      app.querySelectorAll(".row-menu.open").forEach((m) => m.classList.remove("open"));
      const i = parseInt(btn.dataset.updatePack!, 10);
      showToast("辞書をダウンロードしています...");
      try {
        state = await invoke<AppState>("update_dict_pack", { index: i });
        render();
        showToast("最新辞書を更新しました");
      } catch (e) {
        showToast(String(e));
      }
    };
  });

  app.querySelectorAll<HTMLButtonElement>("[data-del-pack]").forEach((btn) => {
    btn.onclick = () => {
      app.querySelectorAll(".row-menu.open").forEach((m) => m.classList.remove("open"));
      if (!state) return;
      state.config.dict_packs.splice(parseInt(btn.dataset.delPack!, 10), 1);
      void saveConfig("辞書パックを削除しました");
    };
  });

  const activeProfile = () => {
    if (!state || state.config.active_style_preset === "none") return null;
    return state.config.style_profiles.find((p) => p.id === state!.config.active_style_preset) || null;
  };

  document.getElementById("stylePreset")?.addEventListener("change", (ev) => {
    if (!state) return;
    styleMode = "idle";
    editingRuleIdx = null;
    state.config.active_style_preset = (ev.target as HTMLSelectElement).value;
    void saveConfig("文章スタイルを変更しました");
  });

  document.getElementById("btnNewStyle")?.addEventListener("click", () => {
    styleMode = styleMode === "creating" ? "idle" : "creating";
    editingRuleIdx = null;
    render();
    (document.getElementById("newStyleName") as HTMLInputElement | null)?.focus();
  });

  document.getElementById("btnStyleMenu")?.addEventListener("click", (ev) => {
    ev.stopPropagation();
    const target = document.getElementById("style-menu");
    const wasOpen = target?.classList.contains("open");
    app.querySelectorAll(".row-menu.open").forEach((m) => m.classList.remove("open"));
    if (target && !wasOpen) target.classList.add("open");
  });

  document.getElementById("btnRenameStyle")?.addEventListener("click", () => {
    app.querySelectorAll(".row-menu.open").forEach((m) => m.classList.remove("open"));
    styleMode = "renaming";
    editingRuleIdx = null;
    render();
    (document.getElementById("renameStyleName") as HTMLInputElement | null)?.focus();
  });

  document.getElementById("btnDeleteStyle")?.addEventListener("click", () => {
    app.querySelectorAll(".row-menu.open").forEach((m) => m.classList.remove("open"));
    if (!state) return;
    const idx = state.config.style_profiles.findIndex((p) => p.id === state!.config.active_style_preset);
    if (idx >= 0) {
      state.config.style_profiles.splice(idx, 1);
      state.config.active_style_preset = "none";
      styleMode = "idle";
      editingRuleIdx = null;
      void saveConfig("スタイルを削除しました");
    }
  });

  document.getElementById("btnStyleFormCancel")?.addEventListener("click", () => {
    styleMode = "idle";
    render();
  });

  document.getElementById("btnCreateStyleConfirm")?.addEventListener("click", () => {
    if (!state) return;
    const name = (document.getElementById("newStyleName") as HTMLInputElement).value.trim();
    if (!name) return;
    const id = `custom_${Date.now()}`;
    state.config.style_profiles.push({ id, name, rules: [] });
    state.config.active_style_preset = id;
    styleMode = "idle";
    editingRuleIdx = null;
    void saveConfig(`スタイル「${name}」を作成しました`);
  });

  document.getElementById("btnRenameStyleConfirm")?.addEventListener("click", () => {
    const prof = activeProfile();
    if (!prof) return;
    const name = (document.getElementById("renameStyleName") as HTMLInputElement).value.trim();
    if (!name) return;
    prof.name = name;
    styleMode = "idle";
    void saveConfig(`スタイル名を「${name}」に変更しました`);
  });

  document.getElementById("btnAddRule")?.addEventListener("click", () => {
    const prof = activeProfile();
    if (!prof) return;
    const f = (document.getElementById("ruleFrom") as HTMLInputElement).value.trim();
    const t = (document.getElementById("ruleTo") as HTMLInputElement).value.trim();
    const n = (document.getElementById("ruleNote") as HTMLInputElement).value.trim();
    if (!f || !t || f === t) return;
    prof.rules.unshift({ from: f, to: t, note: n || null });
    editingRuleIdx = null;
    void saveConfig(`ルール「${f} → ${t}」を追加しました`);
  });

  app.querySelectorAll<HTMLButtonElement>("[data-edit-rule]").forEach((btn) => {
    btn.onclick = () => {
      editingRuleIdx = parseInt(btn.dataset.editRule!, 10);
      render();
      (document.getElementById("editRuleFrom") as HTMLInputElement | null)?.focus();
    };
  });

  document.getElementById("btnCancelRuleEdit")?.addEventListener("click", () => {
    editingRuleIdx = null;
    render();
  });

  document.getElementById("btnSaveRuleEdit")?.addEventListener("click", (ev) => {
    const prof = activeProfile();
    if (!prof) return;
    const idx = parseInt((ev.currentTarget as HTMLButtonElement).dataset.idx!, 10);
    const f = (document.getElementById("editRuleFrom") as HTMLInputElement).value.trim();
    const t = (document.getElementById("editRuleTo") as HTMLInputElement).value.trim();
    const n = (document.getElementById("editRuleNote") as HTMLInputElement).value.trim();
    if (!f || !t || f === t || !prof.rules[idx]) return;
    prof.rules[idx] = { from: f, to: t, note: n || null };
    editingRuleIdx = null;
    void saveConfig(`ルール「${f} → ${t}」を更新しました`);
  });

  app.querySelectorAll<HTMLButtonElement>("[data-del-rule]").forEach((btn) => {
    btn.onclick = () => {
      const prof = activeProfile();
      if (!prof) return;
      prof.rules.splice(parseInt(btn.dataset.delRule!, 10), 1);
      editingRuleIdx = null;
      void saveConfig("ルールを削除しました");
    };
  });

  document.getElementById("historySearch")?.addEventListener("input", (ev) => {
    historyFilter = (ev.target as HTMLInputElement).value;
    historyPage = 1;
    render();
    const input = document.getElementById("historySearch") as HTMLInputElement | null;
    input?.focus();
    input?.setSelectionRange(historyFilter.length, historyFilter.length);
  });

  document.getElementById("btnHistPrev")?.addEventListener("click", () => {
    if (historyPage > 1) {
      historyPage -= 1;
      render();
    }
  });

  document.getElementById("btnHistNext")?.addEventListener("click", () => {
    historyPage += 1;
    render();
  });

  app.querySelectorAll<HTMLButtonElement>("[data-del-history]").forEach((btn) => {
    btn.onclick = async () => {
      if (!state) return;
      const item = state.history_entries[parseInt(btn.dataset.delHistory!, 10)];
      if (!item) return;
      state = await invoke<AppState>("delete_history_entry", {
        reading: item.reading,
        surface: item.surface,
      });
      render();
      showToast("履歴を削除しました");
    };
  });

  document.getElementById("btnClearHistory")?.addEventListener("click", async () => {
    state = await invoke<AppState>("clear_history");
    historyPage = 1;
    render();
    showToast("履歴をクリアしました");
  });

  document.getElementById("btnResetStats")?.addEventListener("click", async () => {
    state = await invoke<AppState>("reset_stats");
    render();
    showToast("ローカル統計をリセットしました");
  });

  document.getElementById("themeSelect")?.addEventListener("change", (ev) => {
    if (!state) return;
    state.config.theme = (ev.target as HTMLSelectElement).value;
    void saveConfig("テーマを変更しました");
  });
}

document.addEventListener("click", () => {
  document.querySelectorAll(".row-menu.open").forEach((m) => m.classList.remove("open"));
});

window.addEventListener("focus", () => {
  void refreshLiveState();
});

document.addEventListener("visibilitychange", () => {
  if (!document.hidden) void refreshLiveState();
});

window.setInterval(() => {
  if (!document.hidden) void refreshLiveState();
}, 2000);

void loadState();
