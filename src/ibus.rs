use crate::interaction::Session;
use crate::{InputKind, Request};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
#[cfg(unix)]
use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void, CStr, CString};
use std::io::{BufRead, BufReader, Write};
#[cfg(unix)]
use std::sync::{Mutex, OnceLock};

pub const IBUS_SHIFT_MASK: u32 = 1 << 0;
pub const IBUS_CONTROL_MASK: u32 = 1 << 2;
pub const IBUS_MOD1_MASK: u32 = 1 << 3;
pub const IBUS_SUPER_MASK: u32 = 1 << 26;
pub const IBUS_META_MASK: u32 = 1 << 28;
pub const IBUS_RELEASE_MASK: u32 = 1 << 30;

pub const IBUS_KEY_BACKSPACE: u32 = 0xff08;
pub const IBUS_KEY_TAB: u32 = 0xff09;
pub const IBUS_KEY_ISO_LEFT_TAB: u32 = 0xfe20;
pub const IBUS_KEY_RETURN: u32 = 0xff0d;
pub const IBUS_KEY_ESCAPE: u32 = 0xff1b;
pub const IBUS_KEY_KANJI: u32 = 0xff21;
pub const IBUS_KEY_MUHENKAN: u32 = 0xff22;
pub const IBUS_KEY_HENKAN: u32 = 0xff23;
pub const IBUS_KEY_ROMAJI: u32 = 0xff24;
pub const IBUS_KEY_HIRAGANA: u32 = 0xff25;
pub const IBUS_KEY_KATAKANA: u32 = 0xff26;
pub const IBUS_KEY_HIRAGANA_KATAKANA: u32 = 0xff27;
pub const IBUS_KEY_HANKAKU: u32 = 0xff28;
pub const IBUS_KEY_ZENKAKU: u32 = 0xff29;
pub const IBUS_KEY_ZENKAKU_HANKAKU: u32 = 0xff2a;
pub const IBUS_KEY_EISU_SHIFT: u32 = 0xff2f;
pub const IBUS_KEY_EISU_TOGGLE: u32 = 0xff30;
pub const IBUS_KEY_HOME: u32 = 0xff50;
pub const IBUS_KEY_LEFT: u32 = 0xff51;
pub const IBUS_KEY_UP: u32 = 0xff52;
pub const IBUS_KEY_RIGHT: u32 = 0xff53;
pub const IBUS_KEY_DOWN: u32 = 0xff54;
pub const IBUS_KEY_PAGE_UP: u32 = 0xff55;
pub const IBUS_KEY_PAGE_DOWN: u32 = 0xff56;
pub const IBUS_KEY_END: u32 = 0xff57;
pub const IBUS_KEY_KP_ENTER: u32 = 0xff8d;
pub const IBUS_KEY_KP_UP: u32 = 0xff97;
pub const IBUS_KEY_KP_DOWN: u32 = 0xff99;
pub const IBUS_KEY_F6: u32 = 0xffc3;
pub const IBUS_KEY_F7: u32 = 0xffc4;
pub const IBUS_KEY_F8: u32 = 0xffc5;
pub const IBUS_KEY_F9: u32 = 0xffc6;
pub const IBUS_KEY_F10: u32 = 0xffc7;
pub const IBUS_KEY_SPACE: u32 = 0x0020;
pub const IBUS_KEY_GRAVE: u32 = 0x0060;
pub const IBUS_KEY_DELETE: u32 = 0xffff;

pub const IBUS_INPUT_PURPOSE_PASSWORD: u32 = 8;
pub const IBUS_INPUT_PURPOSE_PIN: u32 = 9;
pub const IBUS_INPUT_HINT_PRIVATE: u32 = 1 << 11;

const PAGE_SIZE: usize = 8;
const ZERO_QUERY_TTL_MS: u32 = 6000;
const LIVE_CONV_DEBOUNCE_MS: u32 = 110;

pub use kaeru_engine::{compose_sticky_live_preview, PreeditBuffer};
use kaeru_engine::{
    apply_kana_transform, ImeKey, ImeModifiers, InputCommand, InputKeyFsm, InputModeKind,
    InputStateSync, KanaTransform,
};

pub fn roman_to_kana(input: &str, finish: bool) -> String {
    kaeru_engine::romaji::roman_to_kana(input, finish)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PreeditSpan {
    pub text: String,
    pub focused: bool,
    #[serde(default)]
    pub ghost: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PreeditView {
    pub visible: bool,
    pub text: String,
    pub cursor_chars: u32,
    pub spans: Vec<PreeditSpan>,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LookupView {
    pub visible: bool,
    pub page_size: u32,
    pub cursor_pos: u32,
    #[serde(default = "default_true")]
    pub cursor_visible: bool,
    #[serde(default)]
    pub compact_chip: bool,
    pub candidates: Vec<String>,
    #[serde(default)]
    pub annotations: Vec<String>,
    pub phase: String,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct IbusAction {
    pub context_id: String,
    pub composition_id: u64,
    pub handled: bool,
    #[serde(default)]
    pub dismiss_ui: bool,
    #[serde(default)]
    pub delete_surrounding_chars: usize,
    pub commit_text: Option<String>,
    pub preedit: PreeditView,
    pub lookup: LookupView,
    pub poll_after_ms: Option<u32>,
    #[serde(default)]
    pub state: InputStateSync,
}

#[derive(Clone, Debug, Default)]
struct ComposingState {
    buf: PreeditBuffer,
    predictions: Vec<String>,
    selected_pred: Option<usize>,
    pred_reading: String,
    live_snapshot: Option<Value>,
    live_revision: u64,
    pred_ai_debounce: bool,
    pred_ai_pending: bool,
    live_conversion_counted: bool,
    live_converted_reading: String,
    live_converted_text: Option<String>,
    live_conv_debounce: bool,
    live_last_converted_chars: usize,
    live_last_converted_at: Option<std::time::Instant>,
    pred_pause_debounce: bool,
    pause_settled: bool,
    temp_ascii: bool,
    temp_ascii_mixed_mode: bool,
}

#[derive(Clone, Debug)]
struct ConvertingState {
    reading: String,
    raw_ascii: String,
    revision: u64,
    snapshot: Value,
    selected: usize,
    navigating: bool,
    lookup_visible: bool,
}

#[derive(Clone, Debug, Default)]
enum ContextMode {
    #[default]
    Idle,
    Composing(ComposingState),
    Converting(ConvertingState),
}

#[derive(Clone, Debug)]
struct LastConvRecord {
    before_context: String,
    reading: String,
    committed: String,
    alternatives: Vec<String>,
    at: std::time::Instant,
}

#[derive(Clone, Debug)]
struct PendingRetroFix {
    reading: String,
    old_surface: String,
    new_surface: String,
    right_context: String,
}

#[derive(Clone, Debug, Default)]
struct ContextState {
    composition_id: u64,
    purpose_sensitive: bool,
    hint_private: bool,
    direct_mode: bool,
    left_context: String,
    right_context: String,
    last_commit: Option<(String, String, std::time::Instant)>,
    last_chain_surface: Option<String>,
    last_conv_record: Option<LastConvRecord>,
    pending_retro_fix: Option<PendingRetroFix>,
    zero_query_preds: Vec<String>,
    zero_query_selected: Option<usize>,
    zero_query_expanded: bool,
    zero_query_expires_at: Option<std::time::Instant>,
    zero_query_anchor_tail: Option<String>,
    zero_query_pre_commit_tail: Option<String>,
    zero_query_created_at: Option<std::time::Instant>,
    mode: ContextMode,
}

fn sanitize_context_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_cr = false;
    for ch in text.chars() {
        if ch == '\r' {
            out.push('\n');
            prev_cr = true;
            continue;
        }
        if ch == '\n' {
            if !prev_cr {
                out.push('\n');
            }
            prev_cr = false;
            continue;
        }
        prev_cr = false;
        if ch == '\t' {
            out.push(' ');
        } else if ch == '\u{FFFC}' || ch.is_control() {
            continue;
        } else {
            out.push(ch);
        }
    }
    out
}

fn tail_chars(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else {
        s.chars().skip(count - max_chars).collect()
    }
}

impl ContextState {
    fn clear_zero_query(&mut self) {
        self.zero_query_preds.clear();
        self.zero_query_selected = None;
        self.zero_query_expanded = false;
        self.zero_query_expires_at = None;
        self.zero_query_anchor_tail = None;
        self.zero_query_pre_commit_tail = None;
        self.zero_query_created_at = None;
    }

    fn combined_context(&self) -> String {
        if self.right_context.is_empty() {
            self.left_context.clone()
        } else {
            format!("{} ||| {}", self.left_context, self.right_context)
        }
    }

    fn append_context(&mut self, text: &str) {
        if self.purpose_sensitive || self.hint_private {
            return;
        }
        let clean = sanitize_context_text(text);
        let mut combined: Vec<char> = self.left_context.chars().chain(clean.chars()).collect();
        if combined.len() > 256 {
            combined.drain(..combined.len() - 256);
        }
        self.left_context = combined.into_iter().collect();
    }
}

pub struct IbusBridge {
    pub session: Session,
    config: crate::config::UserConfigHandle,
    stats: crate::stats::StatsTracker,
    last_ai_counted_rev: u64,
    contexts: HashMap<String, ContextState>,
    active_context: Option<String>,
}

/// Thin OS adapter translating X11/IBus `(keyval, state)` into OS-agnostic `(ImeKey, ImeModifiers)`.
fn ibus_event_to_ime_key(keyval: u32, state: u32) -> (ImeKey, ImeModifiers) {
    let mods = ImeModifiers {
        shift: (state & IBUS_SHIFT_MASK) != 0,
        ctrl: (state & IBUS_CONTROL_MASK) != 0,
        alt: (state & IBUS_MOD1_MASK) != 0,
        super_or_meta: (state & (IBUS_SUPER_MASK | IBUS_META_MASK)) != 0,
        is_release: (state & IBUS_RELEASE_MASK) != 0,
    };
    let key = match keyval {
        IBUS_KEY_SPACE => ImeKey::Space,
        IBUS_KEY_RETURN | IBUS_KEY_KP_ENTER => ImeKey::Enter,
        IBUS_KEY_BACKSPACE => ImeKey::Backspace,
        IBUS_KEY_DELETE => ImeKey::Delete,
        IBUS_KEY_ESCAPE => ImeKey::Escape,
        IBUS_KEY_TAB => ImeKey::Tab,
        IBUS_KEY_ISO_LEFT_TAB => ImeKey::BackTab,
        IBUS_KEY_LEFT => ImeKey::Left,
        IBUS_KEY_RIGHT => ImeKey::Right,
        IBUS_KEY_UP | IBUS_KEY_KP_UP => ImeKey::Up,
        IBUS_KEY_DOWN | IBUS_KEY_KP_DOWN => ImeKey::Down,
        IBUS_KEY_PAGE_UP => ImeKey::PageUp,
        IBUS_KEY_PAGE_DOWN => ImeKey::PageDown,
        IBUS_KEY_HOME => ImeKey::Home,
        IBUS_KEY_END => ImeKey::End,
        IBUS_KEY_F6 => ImeKey::FnKana(KanaTransform::Hiragana),
        IBUS_KEY_F7 => ImeKey::FnKana(KanaTransform::Katakana),
        IBUS_KEY_F8 => ImeKey::FnKana(KanaTransform::HalfwidthKatakana),
        IBUS_KEY_F9 => ImeKey::FnKana(KanaTransform::FullwidthAscii),
        IBUS_KEY_F10 => ImeKey::FnKana(KanaTransform::HalfwidthAscii),
        IBUS_KEY_ZENKAKU_HANKAKU
        | IBUS_KEY_KANJI
        | IBUS_KEY_ZENKAKU
        | IBUS_KEY_HANKAKU
        | IBUS_KEY_EISU_TOGGLE
        | IBUS_KEY_EISU_SHIFT => ImeKey::ToggleDirectMode,
        IBUS_KEY_MUHENKAN => ImeKey::SwitchDirectMode,
        IBUS_KEY_HENKAN => ImeKey::Convert,
        IBUS_KEY_HIRAGANA_KATAKANA
        | IBUS_KEY_HIRAGANA
        | IBUS_KEY_KATAKANA
        | IBUS_KEY_ROMAJI => ImeKey::SwitchKanaMode,
        0x0031..=0x0038 => {
            let idx = (keyval - 0x0031) as usize;
            let ch = char::from_u32(keyval).unwrap_or('1');
            ImeKey::DigitSelect(idx, ch)
        }
        0x0021..=0x007e => ImeKey::Char(char::from_u32(keyval).unwrap_or(' ')),
        0xffb0..=0xffb9 => {
            ImeKey::Char(char::from_u32(('0' as u32) + (keyval - 0xffb0)).unwrap_or('0'))
        }
        0xffaa => ImeKey::Char('*'),
        0xffab => ImeKey::Char('+'),
        0xffad => ImeKey::Char('-'),
        0xffae => ImeKey::Char('.'),
        0xffaf => ImeKey::Char('/'),
        _ => ImeKey::Other,
    };
    (key, mods)
}

impl IbusBridge {
    pub fn new(session: Session) -> Self {
        let test_cfg = crate::config::UserConfig {
            prediction_enabled: false,
            inline_prediction_enabled: false,
            zero_query_prediction_enabled: false,
            auto_ascii_enabled: false,
            learning_history_enabled: false,
            candidate_cost_cutoff: 0,
            max_candidates: 64,
            ..crate::config::UserConfig::default()
        };
        Self {
            session,
            config: crate::config::UserConfigHandle::in_memory(test_cfg),
            stats: crate::stats::StatsTracker::in_memory(),
            last_ai_counted_rev: 0,
            contexts: HashMap::new(),
            active_context: None,
        }
    }

    pub fn new_with_user_config(mut session: Session) -> Self {
        let config = crate::config::UserConfigHandle::load_default_or_create();
        let stats = if let Some(p) = config.path() {
            session
                .engine
                .configure_history_storage(crate::history::history_path_for(p));
            eprintln!("Kaeru IME config loaded: {}", p.display());
            crate::stats::StatsTracker::with_path(crate::stats::stats_path_for(p))
        } else {
            crate::stats::StatsTracker::in_memory()
        };
        session.apply_user_config(config.get());
        Self {
            session,
            config,
            stats,
            last_ai_counted_rev: 0,
            contexts: HashMap::new(),
            active_context: None,
        }
    }

    fn reload_config_if_changed(&mut self) {
        let hist_changed = self.session.engine.reload_history_if_changed();
        self.stats.reload_if_changed();
        if self.config.reload_if_changed() {
            self.session.apply_user_config(self.config.get());
        } else if hist_changed {
            let cfg = self.config.get();
            self.session
                .sync_v2_history(cfg.learning_history_enabled, cfg.history_limit);
        }
    }

    fn record_commit_side_effects(
        &mut self,
        context_id: &str,
        reading: Option<&str>,
        committed: &str,
        record_history: bool,
    ) {
        let excluded = self
            .contexts
            .get(context_id)
            .is_some_and(|c| c.purpose_sensitive || c.hint_private);
        if excluded {
            return;
        }
        if record_history {
            if let Some(r) = reading.filter(|s| !s.trim().is_empty()) {
                let req = Request {
                    reading: r.to_string(),
                    context: String::new(),
                    kind: InputKind::Normal,
                    private: false,
                };
                self.session.engine.record_segment_history(&req, committed);
                let prev_surf = self
                    .contexts
                    .get(context_id)
                    .and_then(|c| c.last_chain_surface.clone());
                self.session
                    .record_v2_commit_with_prev(prev_surf.as_deref(), r, committed, false);
            }
        }
        if let Some(ctx) = self.contexts.get_mut(context_id) {
            ctx.last_chain_surface = if kaeru_engine::should_break_chain(committed) {
                None
            } else {
                Some(committed.to_string())
            };
        }
        self.stats.record_commit();
        self.stats.flush_if_dirty();
    }

    /// Post-commit retroactive context verification (Kaeru-native):
    /// After committing `right_committed`, checks whether the newly added right-side context
    /// proves that the immediately preceding committed conversion had a better homophone alternative.
    fn update_retroactive_fix_state(
        &mut self,
        context_id: &str,
        before_this_commit: &str,
        this_reading: &str,
        this_committed: &str,
        this_alternatives: Vec<String>,
    ) {
        let excluded = self
            .contexts
            .get(context_id)
            .is_some_and(|c| c.purpose_sensitive || c.hint_private);
        if excluded || !self.session.is_v2() {
            if let Some(ctx) = self.contexts.get_mut(context_id) {
                ctx.last_conv_record = None;
                ctx.pending_retro_fix = None;
            }
            return;
        }
        let prev_rec = self
            .contexts
            .get(context_id)
            .and_then(|c| c.last_conv_record.clone());
        let mut found_fix: Option<PendingRetroFix> = None;
        if let Some(prev) = prev_rec {
            if prev.at.elapsed() <= std::time::Duration::from_secs(30)
                && !prev.alternatives.is_empty()
                && !this_committed.trim().is_empty()
            {
                if let Some(fix) = self.session.check_retroactive_fix_v2(
                    &prev.before_context,
                    &prev.reading,
                    &prev.committed,
                    &prev.alternatives,
                    this_committed,
                ) {
                    found_fix = Some(PendingRetroFix {
                        reading: fix.reading,
                        old_surface: fix.old_surface,
                        new_surface: fix.new_surface,
                        right_context: this_committed.to_string(),
                    });
                }
            }
        }
        if let Some(ctx) = self.contexts.get_mut(context_id) {
            ctx.pending_retro_fix = found_fix;
            ctx.last_conv_record = if !this_alternatives.is_empty() {
                Some(LastConvRecord {
                    before_context: before_this_commit.to_string(),
                    reading: this_reading.to_string(),
                    committed: this_committed.to_string(),
                    alternatives: this_alternatives,
                    at: std::time::Instant::now(),
                })
            } else {
                None
            };
        }
    }

    fn apply_pending_retro_fix(&mut self, context_id: &str) -> Option<IbusAction> {
        let fix = self
            .contexts
            .get(context_id)
            .and_then(|c| c.pending_retro_fix.clone())?;
        let combined_old = format!("{}{}", fix.old_surface, fix.right_context);
        let left_ends_with_old = self
            .contexts
            .get(context_id)
            .is_some_and(|c| c.left_context.ends_with(&combined_old));
        if !left_ends_with_old {
            if let Some(ctx) = self.contexts.get_mut(context_id) {
                ctx.pending_retro_fix = None;
            }
            return None;
        }
        let del_chars = combined_old.chars().count();
        let replacement = format!("{}{}", fix.new_surface, fix.right_context);
        if let Some(ctx) = self.contexts.get_mut(context_id) {
            let keep_len = ctx.left_context.len().saturating_sub(combined_old.len());
            ctx.left_context.truncate(keep_len);
            ctx.append_context(&replacement);
            ctx.pending_retro_fix = None;
            ctx.last_conv_record = None;
            ctx.clear_zero_query();
        }
        self.session
            .learn_retroactive_fix(&fix.reading, &fix.new_surface);
        let mut act = self.empty_action(context_id, true, Some(replacement));
        act.delete_surrounding_chars = del_chars;
        act.dismiss_ui = true;
        Some(act)
    }

    fn is_noun_compound_part(reading: &str, surface: &str) -> bool {
        let r_len = reading.chars().count();
        let s_len = surface.chars().count();
        if !(1..=6).contains(&r_len) || !(1..=6).contains(&s_len) {
            return false;
        }
        let valid_reading = reading.chars().all(|c| {
            ('ぁ'..='ん').contains(&c)
                || ('ァ'..='ヿ').contains(&c)
                || c == 'ー'
                || c.is_ascii_alphanumeric()
        });
        if !valid_reading {
            return false;
        }
        // Restrict compound suggestions strictly to particle-free noun-like segments:
        // pure Kanji / Katakana / ASCII alphanumeric (no hiragana particles or verb okurigana,
        // no punctuation or spaces), with at least one Kanji or Katakana character.
        let mut has_kanji_or_kata = false;
        for c in surface.chars() {
            let is_kanji = ('一'..='鿿').contains(&c) || matches!(c, '々' | 'ヶ' | 'ヵ');
            let is_kata = ('ァ'..='ヿ').contains(&c) || c == 'ー';
            if is_kanji || is_kata {
                has_kanji_or_kata = true;
            } else if !c.is_ascii_alphanumeric() {
                return false;
            }
        }
        has_kanji_or_kata
    }

    fn maybe_record_compound_suggestion(&mut self, context_id: &str, reading: &str, surface: &str) {
        if !self.config.get().suggest_compounds {
            if let Some(ctx) = self.contexts.get_mut(context_id) {
                ctx.last_commit = None;
            }
            return;
        }
        let now = std::time::Instant::now();
        let cur_valid = Self::is_noun_compound_part(reading, surface);
        let mut compound: Option<(String, String)> = None;
        if let Some(ctx) = self.contexts.get_mut(context_id) {
            if ctx.purpose_sensitive || ctx.hint_private {
                ctx.last_commit = None;
                return;
            }
            if cur_valid {
                if let Some((prev_r, prev_s, prev_t)) = &ctx.last_commit {
                    if now.duration_since(*prev_t) <= std::time::Duration::from_secs(8)
                        && Self::is_noun_compound_part(prev_r, prev_s)
                    {
                        let combined_r = format!("{prev_r}{reading}");
                        let combined_s = format!("{prev_s}{surface}");
                        if combined_r != combined_s {
                            compound = Some((combined_r, combined_s));
                        }
                    }
                }
                ctx.last_commit = Some((reading.to_string(), surface.to_string(), now));
            } else {
                ctx.last_commit = None;
            }
        }
        if let Some((comp_r, comp_s)) = compound {
            let cfg = self.config.get();
            let active_dict = cfg.active_dictionary_set();
            let already_in_dict = active_dict.contains(&(comp_r.clone(), comp_s.clone()));
            if !already_in_dict {
                let notify = cfg.notify_compound_suggestions;
                let limit = cfg.suggestion_limit;
                if let Some(cfg_path) = self.config.path() {
                    crate::config::record_compound_suggestion_with_limit(
                        cfg_path, &comp_r, &comp_s, notify, limit,
                    );
                }
            }
        }
    }

    fn extract_snapshot_candidates(snapshot: &Value) -> Vec<String> {
        snapshot["candidates"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|c| c["text"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }

    fn new_composing_state_for_char(ch: char, auto_ascii_enabled: bool) -> ComposingState {
        let mut comp = ComposingState::default();
        if auto_ascii_enabled && ch.is_ascii_uppercase() {
            comp.temp_ascii = true;
            comp.buf.push_raw_ascii(ch);
        } else {
            comp.buf.push_char(ch);
        }
        comp
    }

    fn selected_pred_preview(comp: &ComposingState, idx: usize) -> Option<String> {
        let word = comp.predictions.get(idx)?;
        if comp.temp_ascii && !comp.temp_ascii_mixed_mode {
            Some(format!(
                "{}{}",
                comp.buf.ascii_prefix_before_current_word(),
                word
            ))
        } else {
            Some(word.clone())
        }
    }

    fn refresh_predictions(&mut self, context_id: &str, comp: &mut ComposingState) {
        self.session.cancel();
        comp.selected_pred = None;
        comp.temp_ascii_mixed_mode = false;
        comp.live_snapshot = None;
        comp.live_revision = 0;
        comp.pred_ai_debounce = false;
        comp.pred_ai_pending = false;
        comp.live_conversion_counted = false;
        comp.live_conv_debounce = false;
        comp.pred_pause_debounce = false;
        comp.pause_settled = false;
        let cfg = self.config.get().clone();
        let want_v2_live = !comp.temp_ascii && self.session.is_v2() && cfg.live_conversion_enabled;
        if !want_v2_live {
            comp.live_converted_reading.clear();
            comp.live_converted_text = None;
            comp.live_last_converted_chars = 0;
            comp.live_last_converted_at = None;
        }
        if !cfg.prediction_enabled && !cfg.inline_prediction_enabled && !want_v2_live {
            comp.predictions.clear();
            comp.pred_reading.clear();
            return;
        }
        let Some(ctx) = self.contexts.get(context_id) else {
            comp.predictions.clear();
            comp.live_converted_reading.clear();
            comp.live_converted_text = None;
            return;
        };
        if ctx.purpose_sensitive {
            comp.predictions.clear();
            comp.pred_reading.clear();
            comp.live_converted_reading.clear();
            comp.live_converted_text = None;
            return;
        }
        if comp.temp_ascii {
            let left_context = ctx.left_context.clone();
            let private = ctx.hint_private;
            let full_text = comp.buf.display_text();
            comp.pred_reading = full_text.clone();
            let cursor_pos = comp.buf.cursor_char_pos();
            let full_char_len = full_text.chars().count();
            let before_cursor: String = full_text.chars().take(cursor_pos).collect();
            let cur_token = before_cursor
                .rsplit(|c: char| c.is_whitespace())
                .next()
                .unwrap_or("");
            if kaeru_engine::is_url_or_path_token(cur_token) {
                comp.predictions.clear();
                return;
            }
            let word_prefix = comp.buf.current_ascii_word_before_cursor();
            if word_prefix.chars().count() >= 2
                && word_prefix
                    .chars()
                    .all(|c| c.is_ascii_alphabetic() || c == '-')
            {
                let limit = cfg.prediction_limit.clamp(1, 6);
                let mut preds = self.session.predict_english_word(
                    &left_context,
                    word_prefix,
                    limit,
                    &cfg.user_dictionary,
                );
                preds.retain(|p| p != word_prefix);
                if !preds.is_empty() {
                    comp.predictions = preds;
                    comp.temp_ascii_mixed_mode = false;
                    return;
                }
            }
            if cfg
                .user_dictionary
                .iter()
                .any(|e| e.surface.is_ascii() && e.surface.eq_ignore_ascii_case(&full_text))
            {
                comp.predictions.clear();
                return;
            }
            if !full_text.chars().any(char::is_whitespace)
                && !kaeru_engine::is_url_or_path_token(&full_text)
                && (3..=32).contains(&full_char_len)
                && cursor_pos == full_char_len
            {
                let mut mixed = self.session.convert_uppercase_mixed(
                    &full_text,
                    &left_context,
                    private,
                    &cfg.user_dictionary,
                );
                mixed.retain(|c| c != &full_text);
                if !mixed.is_empty() {
                    comp.predictions = mixed;
                    comp.temp_ascii_mixed_mode = true;
                    return;
                }
            }
            comp.predictions.clear();
            return;
        }
        let mut kana = comp
            .buf
            .kana_for_lookup(self.session.is_v2() && !comp.buf.kana_prefix().is_empty());
        if self.session.is_v2() && comp.buf.has_interior_ascii() {
            // For English words inside Romaji mode (e.g. `typo` -> `tyぽ`, `typowotyekku` -> `tyぽをちぇっく`),
            // pass the display text minus any trailing unfinished romaji letters so Live Conversion
            // recovers `typo` / `typoをチェック` smoothly without swallowing unfinished trailing keys!
            let disp = comp.buf.display_text();
            let trimmed = disp.trim_end_matches(|c: char| c.is_ascii_alphabetic());
            if !trimmed.is_empty() {
                kana = trimmed.to_string();
            }
        }
        if kana.is_empty() {
            comp.predictions.clear();
            comp.pred_reading.clear();
            comp.live_converted_reading.clear();
            comp.live_converted_text = None;
            comp.live_last_converted_chars = 0;
            comp.live_last_converted_at = None;
            return;
        }
        // Keep the sticky live-converted prefix intact whenever the user extends the reading,
        // so the preedit NEVER flashes back to raw hiragana while typing!
        if !comp.live_converted_reading.is_empty()
            && !kana.starts_with(&comp.live_converted_reading)
        {
            comp.live_converted_reading.clear();
            comp.live_converted_text = None;
            comp.live_last_converted_chars = 0;
            comp.live_last_converted_at = None;
        }
        let left_context = ctx.left_context.clone();
        let combined_context = ctx.combined_context();
        let private = ctx.hint_private;
        comp.pred_reading = kana.clone();
        let req = Request {
            reading: kana.clone(),
            context: combined_context.clone(),
            kind: InputKind::Normal,
            private,
        };
        if self.session.is_v2() {
            comp.live_snapshot = None;
            let kana_chars = kana.chars().count();
            if want_v2_live {
                // Live Conversion mode: convert incrementally AS YOU TYPE at clause boundaries
                // or every few syllables, plus a snappy 110ms tail update — NO auto-popup!
                if !private && cfg.ai_rerank_enabled && kana_chars >= 2 {
                    let tail_len = comp
                        .buf
                        .pending_ascii_tail(!comp.buf.kana_prefix().is_empty())
                        .len();
                    let is_clause_boundary = tail_len == 0
                        && kana_chars > comp.live_last_converted_chars
                        && kana.chars().last().is_some_and(|c| {
                            matches!(
                                c,
                                'は' | 'が' | 'を' | 'に' | 'で' | 'と' | 'の' | 'も' | 'へ'
                                    | 'か' | 'ね' | 'よ' | '、' | '。' | '！' | '？'
                            )
                        });
                    let is_incremental_step = tail_len == 0
                        && kana_chars >= comp.live_last_converted_chars + 3
                        && comp.live_last_converted_at.is_none_or(|t| {
                            t.elapsed() >= std::time::Duration::from_millis(120)
                        });
                    if is_clause_boundary || is_incremental_step {
                        let raw_all = comp.buf.raw_ascii();
                        let live_cands = self.session.live_convert_v2_with_raw_ascii(
                            &kana,
                            raw_all,
                            &combined_context,
                            private,
                            &cfg.user_dictionary,
                        );
                        if let Some(top) = live_cands.first().cloned() {
                            comp.live_converted_reading = kana.clone();
                            comp.live_converted_text = Some(top);
                            comp.live_last_converted_chars = kana_chars;
                            comp.live_last_converted_at = Some(std::time::Instant::now());
                            comp.predictions = live_cands;
                        }
                    }
                    if comp.live_converted_reading != kana {
                        comp.live_conv_debounce = true;
                    }
                }
                return;
            }
            // Normal Conversion mode: keep preedit raw hiragana while typing; wait for a genuine
            // typing pause (`prediction_debounce_ms`, default 500ms) before popping up candidates.
            if cfg.prediction_enabled || cfg.inline_prediction_enabled {
                comp.predictions = self.session.predict(
                    &kana,
                    &left_context,
                    private,
                    cfg.prediction_limit,
                    &cfg.user_dictionary,
                );
            } else {
                comp.predictions.clear();
            }
            let want_pause_popup = cfg.prediction_enabled
                && (!comp.predictions.is_empty()
                    || (cfg.ai_rerank_enabled && !private && (2..=32).contains(&kana_chars)));
            if want_pause_popup {
                comp.pred_pause_debounce = true;
            }
            return;
        }
        if cfg.prediction_enabled {
            if let Ok(snap) = self
                .session
                .submit_unified(req, &cfg.user_dictionary, true, false)
            {
                comp.live_revision = snap["revision"].as_u64().unwrap_or(0);
                let mut cands = Self::extract_snapshot_candidates(&snap);
                if cands.is_empty() {
                    cands = self.session.predict(
                        &kana,
                        &left_context,
                        private,
                        cfg.prediction_limit,
                        &cfg.user_dictionary,
                    );
                }
                comp.predictions = cands;
                comp.live_snapshot = Some(snap);
            } else {
                comp.predictions = self.session.predict(
                    &kana,
                    &left_context,
                    private,
                    cfg.prediction_limit,
                    &cfg.user_dictionary,
                );
            }
            if cfg.prediction_ai_rerank
                && cfg.ai_rerank_enabled
                && !private
                && comp.predictions.len() >= 2
            {
                comp.pred_ai_debounce = true;
            } else if !comp.predictions.is_empty() {
                comp.pred_pause_debounce = true;
            }
        } else if cfg.inline_prediction_enabled {
            comp.predictions = self.session.predict(
                &kana,
                &left_context,
                private,
                cfg.prediction_limit,
                &cfg.user_dictionary,
            );
        } else {
            comp.predictions.clear();
        }
    }

    fn ensure_active_context(&mut self, context_id: &str) {
        if self.active_context.as_deref() != Some(context_id) {
            if let Some(prev_id) = self.active_context.take() {
                if let Some(prev) = self.contexts.get_mut(&prev_id) {
                    if matches!(prev.mode, ContextMode::Converting(_)) {
                        self.session.cancel();
                        prev.mode = ContextMode::Idle;
                    }
                }
            }
            self.active_context = Some(context_id.to_string());
        }
        self.contexts.entry(context_id.to_string()).or_default();
    }

    fn empty_action(
        &self,
        context_id: &str,
        handled: bool,
        commit_text: Option<String>,
    ) -> IbusAction {
        let (comp_id, state) = self
            .contexts
            .get(context_id)
            .map(|c| {
                let mode = match &c.mode {
                    ContextMode::Idle => {
                        if !c.zero_query_preds.is_empty() {
                            InputModeKind::ZeroQuery {
                                expanded: c.zero_query_expanded,
                            }
                        } else {
                            InputModeKind::Idle
                        }
                    }
                    ContextMode::Composing(comp) => InputModeKind::Composing {
                        has_predictions: !comp.predictions.is_empty(),
                        temp_ascii: comp.temp_ascii,
                    },
                    ContextMode::Converting(_) => InputModeKind::Converting,
                };
                (
                    c.composition_id,
                    InputStateSync {
                        mode,
                        direct_mode: c.direct_mode,
                    },
                )
            })
            .unwrap_or((0, InputStateSync::default()));
        IbusAction {
            context_id: context_id.to_string(),
            composition_id: comp_id,
            handled,
            dismiss_ui: false,
            delete_surrounding_chars: 0,
            commit_text,
            preedit: PreeditView::default(),
            lookup: LookupView::default(),
            poll_after_ms: None,
            state,
        }
    }

    fn build_zero_query_action(
        &self,
        context_id: &str,
        commit_text: Option<String>,
    ) -> IbusAction {
        let Some(ctx) = self.contexts.get(context_id) else {
            return self.empty_action(context_id, commit_text.is_some(), commit_text);
        };
        if ctx.zero_query_preds.is_empty() {
            return self.empty_action(context_id, commit_text.is_some(), commit_text);
        }
        let cfg = self.config.get();
        let now = std::time::Instant::now();
        let poll_after_ms = ctx.zero_query_expires_at.map(|exp| {
            let rem = exp.saturating_duration_since(now).as_millis() as u32;
            rem.clamp(50, ZERO_QUERY_TTL_MS)
        });
        let sel_idx = ctx
            .zero_query_selected
            .unwrap_or(0)
            .min(ctx.zero_query_preds.len() - 1);
        let top = ctx.zero_query_preds[sel_idx].clone();
        if !ctx.zero_query_expanded && cfg.inline_prediction_style == "ghost" {
            return IbusAction {
                context_id: context_id.to_string(),
                composition_id: ctx.composition_id,
                handled: true,
                dismiss_ui: false,
                delete_surrounding_chars: 0,
                commit_text,
                preedit: PreeditView {
                    visible: true,
                    text: top.clone(),
                    cursor_chars: 0,
                    spans: vec![PreeditSpan {
                        text: top,
                        focused: false,
                        ghost: true,
                    }],
                },
                lookup: LookupView::default(),
                poll_after_ms,
                state: InputStateSync {
                    mode: InputModeKind::ZeroQuery { expanded: false },
                    direct_mode: ctx.direct_mode,
                },
            };
        }
        if !ctx.zero_query_expanded {
            return IbusAction {
                context_id: context_id.to_string(),
                composition_id: ctx.composition_id,
                handled: true,
                dismiss_ui: false,
                delete_surrounding_chars: 0,
                commit_text,
                preedit: PreeditView::default(),
                lookup: LookupView {
                    visible: true,
                    page_size: 1,
                    cursor_pos: 0,
                    cursor_visible: true,
                    compact_chip: true,
                    candidates: vec![top],
                    annotations: vec!["Tab".to_string()],
                    phase: "zero_query".to_string(),
                    detail: "zero_query".to_string(),
                },
                poll_after_ms,
                state: InputStateSync {
                    mode: InputModeKind::ZeroQuery { expanded: false },
                    direct_mode: ctx.direct_mode,
                },
            };
        }
        let mut annotations = vec![String::new(); ctx.zero_query_preds.len()];
        if let Some(a) = annotations.get_mut(sel_idx) {
            *a = "Tab".to_string();
        }
        IbusAction {
            context_id: context_id.to_string(),
            composition_id: ctx.composition_id,
            handled: true,
            dismiss_ui: false,
            delete_surrounding_chars: 0,
            commit_text,
            preedit: PreeditView::default(),
            lookup: LookupView {
                visible: true,
                page_size: PAGE_SIZE as u32,
                cursor_pos: sel_idx as u32,
                cursor_visible: true,
                compact_chip: false,
                candidates: ctx.zero_query_preds.clone(),
                annotations,
                phase: "zero_query".to_string(),
                detail: "zero_query_expanded".to_string(),
            },
            poll_after_ms,
            state: InputStateSync {
                mode: InputModeKind::ZeroQuery { expanded: true },
                direct_mode: ctx.direct_mode,
            },
        }
    }

    fn finish_commit_to_idle(&mut self, context_id: &str, committed: String) -> IbusAction {
        let cfg = self.config.get().clone();
        let eligible = cfg.inline_prediction_enabled
            && cfg.zero_query_prediction_enabled
            && !kaeru_engine::should_break_chain(&committed)
            && self
                .contexts
                .get(context_id)
                .is_some_and(|c| !c.purpose_sensitive && !c.hint_private && !c.direct_mode);
        if !eligible {
            if let Some(ctx) = self.contexts.get_mut(context_id) {
                ctx.clear_zero_query();
            }
            return self.empty_action(context_id, true, Some(committed));
        }
        let (left_ctx, private) = {
            let ctx = self.contexts.get(context_id).unwrap();
            (ctx.left_context.clone(), ctx.hint_private)
        };
        let limit = cfg.prediction_limit.clamp(1, 6);
        let preds = self.session.zero_query_predictions(&left_ctx, private, limit);
        if preds.is_empty() {
            if let Some(ctx) = self.contexts.get_mut(context_id) {
                ctx.clear_zero_query();
            }
            return self.empty_action(context_id, true, Some(committed));
        }
        if let Some(ctx) = self.contexts.get_mut(context_id) {
            let clean_committed = sanitize_context_text(&committed);
            let pre_commit_tail = ctx
                .left_context
                .strip_suffix(&clean_committed)
                .map(|before| tail_chars(before, 32));
            let anchor_tail = tail_chars(&ctx.left_context, 32);
            ctx.zero_query_preds = preds;
            ctx.zero_query_selected = None;
            ctx.zero_query_expanded = false;
            let now = std::time::Instant::now();
            ctx.zero_query_created_at = Some(now);
            ctx.zero_query_expires_at = Some(
                now + std::time::Duration::from_millis(u64::from(ZERO_QUERY_TTL_MS)),
            );
            ctx.zero_query_anchor_tail = Some(anchor_tail);
            ctx.zero_query_pre_commit_tail = pre_commit_tail;
        }
        self.build_zero_query_action(context_id, Some(committed))
    }

    fn candidate_source_annotation(_source: &str) -> &'static str {
        ""
    }

    fn converting_display_candidates_and_annotations(
        conv: &ConvertingState,
    ) -> (Vec<String>, Vec<String>) {
        let detail = conv.snapshot["detail"].as_str().unwrap_or("");
        let focused_seg = conv.snapshot["focused_segment"].as_u64().unwrap_or(0) as usize;
        if detail == "segment_editing" {
            if let Some(seg_cands) = conv.snapshot["segments"]
                .as_array()
                .and_then(|segs| segs.get(focused_seg))
                .and_then(|s| s["candidates"].as_array())
                .filter(|c| !c.is_empty())
            {
                let mut texts = Vec::with_capacity(seg_cands.len());
                let mut anns = Vec::with_capacity(seg_cands.len());
                for c in seg_cands.iter().take(64) {
                    if let Some(t) = c["text"].as_str() {
                        texts.push(t.to_string());
                        anns.push(
                            Self::candidate_source_annotation(c["source"].as_str().unwrap_or(""))
                                .to_string(),
                        );
                    }
                }
                return (texts, anns);
            }
        }
        let arr = conv.snapshot["candidates"].as_array();
        let mut texts = Vec::with_capacity(arr.map_or(0, |a| a.len()));
        let mut anns = Vec::with_capacity(arr.map_or(0, |a| a.len()));
        if let Some(arr) = arr {
            for c in arr {
                if let Some(t) = c["text"].as_str() {
                    texts.push(t.to_string());
                    anns.push(
                        Self::candidate_source_annotation(c["source"].as_str().unwrap_or(""))
                            .to_string(),
                    );
                }
            }
        }
        (texts, anns)
    }

    fn converting_candidate_count(conv: &ConvertingState) -> usize {
        Self::converting_display_candidates_and_annotations(conv).0.len()
    }

    fn converting_selected_full_text(conv: &ConvertingState, idx: usize) -> String {
        let detail = conv.snapshot["detail"].as_str().unwrap_or("");
        let focused_seg = conv.snapshot["focused_segment"].as_u64().unwrap_or(0) as usize;
        if detail == "segment_editing" {
            if let Some(segs) = conv.snapshot["segments"].as_array() {
                let mut out = String::new();
                for (i, seg) in segs.iter().enumerate() {
                    let t = if i == focused_seg {
                        seg["candidates"]
                            .as_array()
                            .and_then(|c| c.get(idx))
                            .and_then(|c| c["text"].as_str())
                            .or_else(|| seg["selected_text"].as_str())
                            .unwrap_or("")
                    } else {
                        seg["selected_text"].as_str().unwrap_or("")
                    };
                    out.push_str(t);
                }
                if !out.is_empty() {
                    return out;
                }
            }
        }
        conv.snapshot["candidates"]
            .as_array()
            .and_then(|a| a.get(idx).or_else(|| a.first()))
            .and_then(|c| c["text"].as_str())
            .unwrap_or(&conv.reading)
            .to_string()
    }

    fn build_converting_action(
        context_id: &str,
        composition_id: u64,
        conv: &ConvertingState,
        commit_text: Option<String>,
    ) -> IbusAction {
        let (candidates, annotations) = Self::converting_display_candidates_and_annotations(conv);
        let selected = conv.selected.min(candidates.len().saturating_sub(1));
        let phase = conv.snapshot["phase"]
            .as_str()
            .unwrap_or("base")
            .to_string();
        let detail = conv.snapshot["detail"]
            .as_str()
            .unwrap_or("ready")
            .to_string();
        let focused_seg = conv.snapshot["focused_segment"].as_u64().unwrap_or(0) as usize;
        let selected_segments = conv.snapshot["candidate_segments"]
            .get(selected)
            .and_then(|v| v.as_array());
        let segs = selected_segments.or_else(|| conv.snapshot["segments"].as_array());

        let mut spans = Vec::new();
        let mut cursor_chars = 0u32;
        if let Some(seg_arr) = segs.filter(|a| a.len() > 1 || detail == "segment_editing") {
            let selected_seg_texts = conv.snapshot["candidate_segment_texts"]
                .as_array()
                .and_then(|arr| arr.get(selected))
                .and_then(|v| v.as_array());
            let mut cursor_set = false;
            for (i, seg) in seg_arr.iter().enumerate() {
                let text = if i == focused_seg && detail == "segment_editing" {
                    candidates
                        .get(selected)
                        .cloned()
                        .or_else(|| seg["selected_text"].as_str().map(str::to_owned))
                        .unwrap_or_default()
                } else if selected_segments.is_some() {
                    seg["selected_text"].as_str().unwrap_or("").to_string()
                } else if detail != "segment_editing" {
                    selected_seg_texts
                        .and_then(|arr| arr.get(i))
                        .and_then(|v| v.as_str())
                        .or_else(|| seg["selected_text"].as_str())
                        .unwrap_or("")
                        .to_string()
                } else {
                    seg["selected_text"].as_str().unwrap_or("").to_string()
                };
                if i == focused_seg {
                    cursor_set = true;
                } else if !cursor_set {
                    cursor_chars += text.chars().count() as u32;
                }
                spans.push(PreeditSpan {
                    text,
                    focused: i == focused_seg,
                    ghost: false,
                });
            }
            if detail != "segment_editing" {
                if let Some(target_sentence) = candidates.get(selected) {
                    let current_concat: String = spans.iter().map(|s| s.text.as_str()).collect();
                    if &current_concat != target_sentence {
                        spans.clear();
                        cursor_chars = target_sentence.chars().count() as u32;
                        spans.push(PreeditSpan {
                            text: target_sentence.clone(),
                            focused: true,
                            ghost: false,
                        });
                    }
                }
            }
        } else {
            let surface = candidates
                .get(selected)
                .cloned()
                .unwrap_or_else(|| conv.reading.clone());
            cursor_chars = surface.chars().count() as u32;
            spans.push(PreeditSpan {
                text: surface,
                focused: true,
                ghost: false,
            });
        }
        let full_preedit: String = spans.iter().map(|s| s.text.as_str()).collect();
        let poll_after_ms = if detail == "reranking_pending" && !conv.navigating {
            Some(15)
        } else {
            None
        };
        IbusAction {
            context_id: context_id.to_string(),
            composition_id,
            handled: true,
            dismiss_ui: false,
            delete_surrounding_chars: 0,
            commit_text,
            preedit: PreeditView {
                visible: !full_preedit.is_empty(),
                text: full_preedit,
                cursor_chars,
                spans,
            },
            lookup: LookupView {
                visible: conv.lookup_visible && !candidates.is_empty(),
                page_size: PAGE_SIZE as u32,
                cursor_pos: selected as u32,
                cursor_visible: true,
                compact_chip: false,
                candidates,
                annotations,
                phase,
                detail,
            },
            poll_after_ms,
            state: InputStateSync {
                mode: InputModeKind::Converting,
                direct_mode: false,
            },
        }
    }

    fn build_composing_action(
        context_id: &str,
        composition_id: u64,
        comp: &ComposingState,
        commit_text: Option<String>,
        cfg: &crate::config::UserConfig,
    ) -> IbusAction {
        let showing_raw = comp.selected_pred.is_none() && comp.live_converted_text.is_none();
        let user_text = comp
            .selected_pred
            .and_then(|idx| Self::selected_pred_preview(comp, idx))
            .or_else(|| {
                let live = comp.live_converted_text.as_deref()?;
                let tail = comp.buf.pending_ascii_tail(!comp.buf.kana_prefix().is_empty());
                compose_sticky_live_preview(
                    &comp.live_converted_reading,
                    live,
                    comp.buf.kana_prefix(),
                    &comp.pred_reading,
                    &tail,
                )
            })
            .unwrap_or_else(|| comp.buf.display_text());
        let user_len = user_text.chars().count() as u32;
        let cursor_chars = if showing_raw {
            (comp.buf.cursor_char_pos() as u32).min(user_len)
        } else {
            user_len
        };
        let has_preds = !comp.predictions.is_empty();
        let cur_word = comp.buf.current_ascii_word_before_cursor();
        let top_compare = if comp.temp_ascii && !comp.temp_ascii_mixed_mode {
            cur_word
        } else {
            user_text.as_str()
        };
        let top_pred = comp
            .predictions
            .first()
            .filter(|p| p.as_str() != top_compare);
        let poll_after_ms = if comp.selected_pred.is_none() {
            if comp.live_conv_debounce {
                Some(LIVE_CONV_DEBOUNCE_MS)
            } else if comp.pred_pause_debounce || comp.pred_ai_debounce {
                Some(cfg.prediction_debounce_ms)
            } else if comp.pred_ai_pending {
                Some(15)
            } else {
                None
            }
        } else {
            None
        };

        let mut preedit_text = user_text.clone();
        let mut preedit_spans = if user_text.is_empty() {
            Vec::new()
        } else {
            vec![PreeditSpan {
                text: user_text.clone(),
                focused: true,
                ghost: false,
            }]
        };
        let mut lookup = LookupView::default();

        let in_live_mode = cfg.live_conversion_enabled && !comp.temp_ascii;
        let show_inline_chip_or_ghost = comp.selected_pred.is_none()
            && !in_live_mode
            && cfg.inline_prediction_enabled
            && (!cfg.prediction_enabled || comp.temp_ascii_mixed_mode);
        let allow_multi_popup = if in_live_mode {
            comp.selected_pred.is_some()
        } else {
            (cfg.prediction_enabled || comp.selected_pred.is_some())
                && (comp.pause_settled || comp.selected_pred.is_some())
        };
        if show_inline_chip_or_ghost {
            if let Some(top) = top_pred {
                let ghost_suffix = if cfg.inline_prediction_style == "ghost"
                    && cursor_chars == user_len
                {
                    let base = if comp.temp_ascii && !comp.temp_ascii_mixed_mode {
                        cur_word
                    } else {
                        user_text.as_str()
                    };
                    if base.is_empty() {
                        None
                    } else {
                        top.strip_prefix(base).filter(|s| !s.is_empty())
                    }
                } else {
                    None
                };
                if let Some(suffix) = ghost_suffix {
                    preedit_text.push_str(suffix);
                    preedit_spans.push(PreeditSpan {
                        text: suffix.to_string(),
                        focused: false,
                        ghost: true,
                    });
                } else {
                    lookup = LookupView {
                        visible: true,
                        page_size: 1,
                        cursor_pos: 0,
                        cursor_visible: true,
                        compact_chip: true,
                        candidates: vec![top.clone()],
                        annotations: vec!["Tab".to_string()],
                        phase: "prediction".to_string(),
                        detail: "prediction_chip".to_string(),
                    };
                }
            }
        } else if allow_multi_popup && has_preds {
            lookup = LookupView {
                visible: true,
                page_size: PAGE_SIZE as u32,
                cursor_pos: comp.selected_pred.unwrap_or(0) as u32,
                cursor_visible: comp.selected_pred.is_some(),
                compact_chip: false,
                candidates: comp.predictions.clone(),
                annotations: Vec::new(),
                phase: if comp.live_converted_text.is_some() {
                    "live_conversion".to_string()
                } else {
                    "prediction".to_string()
                },
                detail: if comp.live_converted_text.is_some() {
                    "live_conversion".to_string()
                } else if comp.live_conv_debounce || comp.pred_ai_debounce || comp.pred_ai_pending {
                    "prediction_reranking_pending".to_string()
                } else {
                    "prediction".to_string()
                },
            };
        } else if comp.live_converted_text.is_some() {
            lookup.phase = "live_conversion".to_string();
            lookup.detail = "live_conversion".to_string();
        }

        IbusAction {
            context_id: context_id.to_string(),
            composition_id,
            handled: true,
            dismiss_ui: false,
            delete_surrounding_chars: 0,
            commit_text,
            preedit: PreeditView {
                visible: !preedit_text.is_empty(),
                text: preedit_text,
                cursor_chars,
                spans: preedit_spans,
            },
            lookup,
            poll_after_ms,
            state: InputStateSync {
                mode: InputModeKind::Composing {
                    has_predictions: has_preds,
                    temp_ascii: comp.temp_ascii,
                },
                direct_mode: false,
            },
        }
    }

    pub fn focus_in(&mut self, context_id: &str) -> IbusAction {
        self.reload_config_if_changed();
        self.ensure_active_context(context_id);
        let cfg = self.config.get().clone();
        let expired = self
            .contexts
            .get(context_id)
            .is_some_and(|c| {
                c.zero_query_expires_at
                    .is_some_and(|exp| std::time::Instant::now() >= exp)
            });
        if expired {
            if let Some(ctx) = self.contexts.get_mut(context_id) {
                ctx.clear_zero_query();
            }
        }
        let ctx = self.contexts.get(context_id).unwrap();
        match &ctx.mode {
            ContextMode::Idle => {
                if !ctx.zero_query_preds.is_empty() {
                    self.build_zero_query_action(context_id, None)
                } else {
                    self.empty_action(context_id, true, None)
                }
            }
            ContextMode::Composing(comp) => Self::build_composing_action(
                context_id,
                ctx.composition_id,
                comp,
                None,
                &cfg,
            ),
            ContextMode::Converting(conv) => {
                Self::build_converting_action(context_id, ctx.composition_id, conv, None)
            }
        }
    }

    pub fn focus_out(&mut self, context_id: &str) -> IbusAction {
        self.stats.flush_if_dirty();
        if let Some(ctx) = self.contexts.get_mut(context_id) {
            if matches!(ctx.mode, ContextMode::Converting(_)) {
                self.session.cancel();
            }
            ctx.mode = ContextMode::Idle;
            ctx.last_commit = None;
            ctx.last_chain_surface = None;
            ctx.left_context.clear();
            ctx.right_context.clear();
            ctx.clear_zero_query();
        }
        if self.active_context.as_deref() == Some(context_id) {
            self.active_context = None;
            self.session.clear_v2_commit_chain();
        }
        self.empty_action(context_id, true, None)
    }

    pub fn reset(&mut self, context_id: &str) -> IbusAction {
        if self.active_context.as_deref() == Some(context_id) {
            self.session.cancel();
        }
        if let Some(ctx) = self.contexts.get_mut(context_id) {
            ctx.composition_id = ctx.composition_id.wrapping_add(1);
            ctx.mode = ContextMode::Idle;
            ctx.clear_zero_query();
            ctx.last_chain_surface = None;
        }
        self.empty_action(context_id, true, None)
    }

    /// Sync surrounding text while `Idle`. Returns `true` if active zero-query predictions were
    /// dismissed because the caret moved away from the post-commit anchor.
    pub fn set_surrounding_text(&mut self, context_id: &str, text: &str, cursor_pos: u32) -> bool {
        // Do NOT call ensure_active_context here: a background window's surrounding-text update
        // must never steal active focus or cancel another window's active conversion!
        let ctx = self.contexts.entry(context_id.to_string()).or_default();
        if ctx.purpose_sensitive || ctx.hint_private {
            ctx.left_context.clear();
            ctx.right_context.clear();
            return false;
        }
        // Only sync surrounding text while Idle so we don't overwrite active composition state.
        if !matches!(ctx.mode, ContextMode::Idle) {
            return false;
        }
        let chars: Vec<char> = text.chars().collect();
        let end = (cursor_pos as usize).min(chars.len());
        let start = end.saturating_sub(256);
        let raw_before: String = chars[start..end].iter().collect();
        let after_end = (end + 64).min(chars.len());
        let raw_after: String = chars[end..after_end].iter().collect();
        let new_left = sanitize_context_text(&raw_before);
        let new_right = sanitize_context_text(&raw_after);

        if !ctx.zero_query_preds.is_empty() {
            let matches_tail = |expected: &str| {
                if expected.is_empty() {
                    new_left.is_empty()
                } else {
                    new_left.ends_with(expected)
                }
            };
            let matches_anchor = ctx
                .zero_query_anchor_tail
                .as_deref()
                .is_some_and(matches_tail);
            if matches_anchor {
                ctx.left_context = new_left;
                ctx.right_context = new_right;
                return false;
            }
            let within_pre_commit_window = ctx
                .zero_query_created_at
                .is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(120));
            let matches_pre_commit = within_pre_commit_window
                && ctx
                    .zero_query_pre_commit_tail
                    .as_deref()
                    .is_some_and(matches_tail);
            if matches_pre_commit {
                // Delayed pre-commit echo before editor finishes applying commit_text: keep
                // zero-query predictions and preserve post-commit left_context.
                return false;
            }
            ctx.clear_zero_query();
            ctx.last_chain_surface = None;
            ctx.left_context = new_left;
            ctx.right_context = new_right;
            return true;
        }

        // Always sync (including empty `""`) so clearing a text box / sending a chat message
        // clears stale context instead of poisoning the next conversion!
        ctx.left_context = new_left;
        ctx.right_context = new_right;
        false
    }

    pub fn set_content_type(&mut self, context_id: &str, purpose: u32, hints: u32) -> IbusAction {
        self.ensure_active_context(context_id);
        let sensitive = purpose == IBUS_INPUT_PURPOSE_PASSWORD || purpose == IBUS_INPUT_PURPOSE_PIN;
        let private = (hints & IBUS_INPUT_HINT_PRIVATE) != 0;
        let ctx = self.contexts.get_mut(context_id).unwrap();
        ctx.purpose_sensitive = sensitive;
        ctx.hint_private = private;
        if sensitive {
            self.session.cancel();
            ctx.left_context.clear();
            ctx.right_context.clear();
            ctx.last_chain_surface = None;
            ctx.clear_zero_query();
            ctx.composition_id = ctx.composition_id.wrapping_add(1);
            ctx.mode = ContextMode::Idle;
        } else if private {
            ctx.clear_zero_query();
            ctx.last_chain_surface = None;
        }
        self.empty_action(context_id, true, None)
    }

    pub fn poll(&mut self, context_id: &str) -> Result<IbusAction, String> {
        if self.active_context.as_deref() != Some(context_id) {
            return Ok(self.empty_action(context_id, false, None));
        }
        let cfg = self.config.get().clone();
        let Some(ctx) = self.contexts.get_mut(context_id) else {
            return Ok(self.empty_action(context_id, false, None));
        };
        let comp_id = ctx.composition_id;
        let left_context = ctx.left_context.clone();
        let combined_context = ctx.combined_context();
        let purpose_sensitive = ctx.purpose_sensitive;
        let private = ctx.hint_private;
        match &mut ctx.mode {
            ContextMode::Converting(conv) => {
                if conv.navigating {
                    return Ok(Self::build_converting_action(
                        context_id, comp_id, conv, None,
                    ));
                }
                let latest = self.session.poll(conv.revision)?;
                if !purpose_sensitive && !private && conv.revision != self.last_ai_counted_rev {
                    let phase = latest["phase"].as_str().unwrap_or("");
                    let detail = latest["detail"].as_str().unwrap_or("");
                    if phase == "reranked" {
                        self.last_ai_counted_rev = conv.revision;
                        let elapsed_us = latest["total_us"].as_u64().unwrap_or(0);
                        self.stats.record_ai_rerank(elapsed_us, false);
                        self.stats.flush_if_dirty();
                    } else if matches!(detail, "deadline_fallback" | "model_error_fallback") {
                        self.last_ai_counted_rev = conv.revision;
                        let elapsed_us = latest["total_us"].as_u64().unwrap_or(0);
                        self.stats.record_response_sample(elapsed_us);
                        self.stats.flush_if_dirty();
                    }
                }
                conv.snapshot = latest;
                Ok(Self::build_converting_action(
                    context_id, comp_id, conv, None,
                ))
            }
            ContextMode::Composing(comp) => {
                if comp.selected_pred.is_some() {
                    return Ok(self.empty_action(context_id, false, None));
                }
                if comp.live_conv_debounce {
                    comp.live_conv_debounce = false;
                    let mut changed = false;
                    if self.session.is_v2()
                        && !private
                        && cfg.live_conversion_enabled
                        && cfg.ai_rerank_enabled
                        && comp.pred_reading.chars().count() >= 2
                    {
                        let tail_len = comp
                            .buf
                            .pending_ascii_tail(!comp.buf.kana_prefix().is_empty())
                            .len();
                        let raw_all = comp.buf.raw_ascii();
                        let raw_for_live = if tail_len > 0 && raw_all.len() > tail_len {
                            &raw_all[..raw_all.len() - tail_len]
                        } else {
                            raw_all
                        };
                        let live_cands = self.session.live_convert_v2_with_raw_ascii(
                            &comp.pred_reading,
                            raw_for_live,
                            &combined_context,
                            private,
                            &cfg.user_dictionary,
                        );
                        if let Some(top) = live_cands.first().cloned() {
                            comp.live_converted_reading = comp.pred_reading.clone();
                            comp.live_converted_text = Some(top);
                            comp.live_last_converted_chars = comp.pred_reading.chars().count();
                            comp.live_last_converted_at = Some(std::time::Instant::now());
                            comp.predictions = live_cands;
                            changed = true;
                        }
                    }
                    if changed {
                        return Ok(Self::build_composing_action(
                            context_id,
                            comp_id,
                            comp,
                            None,
                            &cfg,
                        ));
                    }
                    return Ok(self.empty_action(context_id, false, None));
                }
                if comp.pred_pause_debounce {
                    comp.pred_pause_debounce = false;
                    comp.pause_settled = true;
                    let mut changed = false;
                    if self.session.is_v2() && !private && cfg.ai_rerank_enabled {
                        let mut top_surface: Option<String> = None;
                        if cfg.prediction_enabled && comp.pred_reading.chars().count() >= 2 {
                            let tail_len = comp
                                .buf
                                .pending_ascii_tail(!comp.buf.kana_prefix().is_empty())
                                .len();
                            let raw_all = comp.buf.raw_ascii();
                            let raw_for_live = if tail_len > 0 && raw_all.len() > tail_len {
                                &raw_all[..raw_all.len() - tail_len]
                            } else {
                                raw_all
                            };
                            let live_cands = self.session.live_convert_v2_with_raw_ascii(
                                &comp.pred_reading,
                                raw_for_live,
                                &combined_context,
                                private,
                                &cfg.user_dictionary,
                            );
                            if let Some(top) = live_cands.first().cloned() {
                                top_surface = Some(top);
                                let mut merged = live_cands;
                                for p in comp.predictions.drain(..) {
                                    if !merged.contains(&p) {
                                        merged.push(p);
                                    }
                                }
                                merged.truncate(cfg.prediction_limit.max(4));
                                if !merged.is_empty() {
                                    comp.predictions = merged;
                                    changed = true;
                                }
                            }
                        }
                        if cfg.prediction_enabled
                            && cfg.prediction_ai_rerank
                            && comp.pred_reading.chars().count() >= 3
                        {
                            let conts = self.session.predict_v2_continuations(
                                &comp.pred_reading,
                                &left_context,
                                top_surface.as_deref(),
                                private,
                                3,
                            );
                            if !conts.is_empty() {
                                let keep_top = if comp.pred_reading.chars().count() >= 5 {
                                    1
                                } else {
                                    3
                                };
                                let mut insert_pos = comp.predictions.len().min(keep_top);
                                for cont in conts {
                                    if !comp.predictions.contains(&cont) {
                                        comp.predictions.insert(insert_pos, cont);
                                        insert_pos += 1;
                                        changed = true;
                                    }
                                }
                                comp.predictions.truncate(cfg.prediction_limit.max(6));
                            }
                        }
                    }
                    if changed || (cfg.prediction_enabled && !comp.predictions.is_empty()) {
                        return Ok(Self::build_composing_action(
                            context_id,
                            comp_id,
                            comp,
                            None,
                            &cfg,
                        ));
                    }
                    return Ok(self.empty_action(context_id, false, None));
                }
                if comp.pred_ai_debounce {
                    comp.pred_ai_debounce = false;
                    comp.pause_settled = true;
                    let raw_ascii = comp.buf.raw_ascii().to_string();
                    let req = Request {
                        reading: comp.pred_reading.clone(),
                        context: combined_context,
                        kind: InputKind::Normal,
                        private,
                    };
                    if let Ok(snap) = self.session.submit_unified_with_raw_ascii(
                        req,
                        &raw_ascii,
                        &cfg.user_dictionary,
                        true,
                        true,
                    ) {
                        comp.live_revision = snap["revision"].as_u64().unwrap_or(0);
                        let pending = snap["detail"].as_str() == Some("reranking_pending");
                        let cands = Self::extract_snapshot_candidates(&snap);
                        if !cands.is_empty() {
                            comp.predictions = cands;
                        }
                        comp.live_snapshot = Some(snap);
                        comp.pred_ai_pending = pending;
                        return Ok(Self::build_composing_action(
                            context_id,
                            comp_id,
                            comp,
                            None,
                            &cfg,
                        ));
                    }
                    return Ok(self.empty_action(context_id, false, None));
                }
                if comp.pred_ai_pending && comp.live_revision > 0 {
                    if let Ok(latest) = self.session.poll(comp.live_revision) {
                        let pending = latest["detail"].as_str() == Some("reranking_pending");
                        if !purpose_sensitive
                            && !private
                            && !pending
                            && comp.live_revision != self.last_ai_counted_rev
                        {
                            let phase = latest["phase"].as_str().unwrap_or("");
                            if phase == "reranked" {
                                self.last_ai_counted_rev = comp.live_revision;
                                let elapsed_us = latest["total_us"].as_u64().unwrap_or(0);
                                let also_conv = !comp.live_conversion_counted;
                                comp.live_conversion_counted = true;
                                self.stats.record_ai_rerank(elapsed_us, also_conv);
                                self.stats.flush_if_dirty();
                            }
                        }
                        let cands = Self::extract_snapshot_candidates(&latest);
                        if !cands.is_empty() {
                            comp.predictions = cands;
                        }
                        comp.live_snapshot = Some(latest);
                        comp.pred_ai_pending = pending;
                        return Ok(Self::build_composing_action(
                            context_id,
                            comp_id,
                            comp,
                            None,
                            &cfg,
                        ));
                    }
                    comp.pred_ai_pending = false;
                }
                Ok(self.empty_action(context_id, false, None))
            }
            ContextMode::Idle => {
                if !ctx.zero_query_preds.is_empty() {
                    let now = std::time::Instant::now();
                    if ctx.zero_query_expires_at.is_some_and(|exp| now >= exp) {
                        ctx.clear_zero_query();
                        let mut act = self.empty_action(context_id, true, None);
                        act.dismiss_ui = true;
                        return Ok(act);
                    }
                    let rem_ms = ctx.zero_query_expires_at.map(|exp| {
                        (exp.saturating_duration_since(now).as_millis() as u32)
                            .clamp(50, ZERO_QUERY_TTL_MS)
                    });
                    let mut act = self.empty_action(context_id, false, None);
                    act.poll_after_ms = rem_ms;
                    return Ok(act);
                }
                Ok(self.empty_action(context_id, false, None))
            }
        }
    }

    pub fn candidate_clicked(
        &mut self,
        context_id: &str,
        page_index: usize,
    ) -> Result<IbusAction, String> {
        self.ensure_active_context(context_id);
        let Some(ctx) = self.contexts.get_mut(context_id) else {
            return Ok(self.empty_action(context_id, false, None));
        };
        if matches!(ctx.mode, ContextMode::Idle) && !ctx.zero_query_preds.is_empty() {
            let page = if ctx.zero_query_expanded {
                ctx.zero_query_selected.unwrap_or(0) / PAGE_SIZE
            } else {
                0
            };
            let idx = page * PAGE_SIZE + page_index;
            let private = ctx.hint_private;
            if let Some(text) = ctx.zero_query_preds.get(idx).cloned() {
                let reading = if private {
                    String::new()
                } else {
                    let r = self.session.reading_for_surface(&text);
                    if r.is_empty() {
                        text.clone()
                    } else {
                        r
                    }
                };
                {
                    let ctx = self.contexts.get_mut(context_id).unwrap();
                    ctx.clear_zero_query();
                    ctx.append_context(&text);
                }
                self.record_commit_side_effects(context_id, Some(&reading), &text, !private);
                return Ok(self.finish_commit_to_idle(context_id, text));
            }
            return Ok(self.empty_action(context_id, false, None));
        }
        if let ContextMode::Composing(comp) = &ctx.mode {
            let page = comp.selected_pred.unwrap_or(0) / PAGE_SIZE;
            let idx = page * PAGE_SIZE + page_index;
            let pred_reading = comp.pred_reading.clone();
            let should_learn = !comp.temp_ascii || comp.temp_ascii_mixed_mode;
            if let Some(text) = Self::selected_pred_preview(comp, idx) {
                self.session.engine.cancel_current();
                let ctx = self.contexts.get_mut(context_id).unwrap();
                ctx.append_context(&text);
                ctx.mode = ContextMode::Idle;
                self.record_commit_side_effects(
                    context_id,
                    Some(&pred_reading),
                    &text,
                    should_learn,
                );
                return Ok(self.finish_commit_to_idle(context_id, text));
            }
            return Ok(self.empty_action(context_id, false, None));
        }
        let ContextMode::Converting(conv) = &ctx.mode else {
            return Ok(self.empty_action(context_id, false, None));
        };
        let total = Self::converting_candidate_count(conv);
        if total == 0 {
            return Ok(self.empty_action(context_id, false, None));
        }
        let selected = conv.selected.min(total - 1);
        let page = selected / PAGE_SIZE;
        let idx = page * PAGE_SIZE + page_index;
        if idx >= total {
            return Ok(self.empty_action(context_id, false, None));
        }
        let text = Self::converting_selected_full_text(conv, idx);
        let rev = conv.revision;
        let committed = match self.session.commit(rev, &text) {
            Ok(val) => val["text"].as_str().unwrap_or(&text).to_string(),
            Err(_) => {
                self.session.cancel();
                text.clone()
            }
        };
        let ctx = self.contexts.get_mut(context_id).unwrap();
        ctx.append_context(&committed);
        ctx.mode = ContextMode::Idle;
        self.record_commit_side_effects(context_id, None, &committed, false);
        Ok(self.finish_commit_to_idle(context_id, committed))
    }

    pub fn page_step(&mut self, context_id: &str, page_delta: isize) -> IbusAction {
        self.ensure_active_context(context_id);
        let Some(ctx) = self.contexts.get_mut(context_id) else {
            return self.empty_action(context_id, false, None);
        };
        let comp_id = ctx.composition_id;
        let ContextMode::Converting(conv) = &mut ctx.mode else {
            return self.empty_action(context_id, false, None);
        };
        let total = Self::converting_candidate_count(conv);
        if total == 0 {
            return self.empty_action(context_id, false, None);
        }
        conv.navigating = true;
        conv.lookup_visible = true;
        let total_pages = total.div_ceil(PAGE_SIZE).max(1) as isize;
        let cur_page = (conv.selected / PAGE_SIZE) as isize;
        let next_page = (cur_page + page_delta).rem_euclid(total_pages) as usize;
        conv.selected = (next_page * PAGE_SIZE).min(total - 1);
        Self::build_converting_action(context_id, comp_id, conv, None)
    }

    pub fn cursor_step(&mut self, context_id: &str, delta: isize) -> IbusAction {
        self.ensure_active_context(context_id);
        let Some(ctx) = self.contexts.get_mut(context_id) else {
            return self.empty_action(context_id, false, None);
        };
        let comp_id = ctx.composition_id;
        let ContextMode::Converting(conv) = &mut ctx.mode else {
            return self.empty_action(context_id, false, None);
        };
        let total = Self::converting_candidate_count(conv);
        if total == 0 {
            return self.empty_action(context_id, false, None);
        }
        conv.navigating = true;
        conv.lookup_visible = true;
        conv.selected = (conv.selected as isize + delta).rem_euclid(total as isize) as usize;
        Self::build_converting_action(context_id, comp_id, conv, None)
    }

    fn converting_commit_and_start(
        &mut self,
        context_id: &str,
        ch: char,
    ) -> Result<IbusAction, String> {
        let ContextMode::Converting(conv) =
            self.contexts.get(context_id).unwrap().mode.clone()
        else {
            return Ok(self.empty_action(context_id, false, None));
        };
        let selected_text = Self::converting_selected_full_text(&conv, conv.selected);
        let committed = match self.session.commit(conv.revision, &selected_text) {
            Ok(val) => val["text"]
                .as_str()
                .unwrap_or(&selected_text)
                .to_string(),
            Err(_) => {
                self.session.cancel();
                selected_text.clone()
            }
        };
        let comp_id = {
            let ctx = self.contexts.get_mut(context_id).unwrap();
            ctx.clear_zero_query();
            ctx.append_context(&committed);
            ctx.composition_id = ctx.composition_id.wrapping_add(1);
            ctx.composition_id
        };
        self.record_commit_side_effects(context_id, None, &committed, false);
        self.maybe_record_compound_suggestion(context_id, &conv.reading, &committed);
        let cfg = self.config.get().clone();
        let mut comp = Self::new_composing_state_for_char(ch, cfg.auto_ascii_enabled);
        self.refresh_predictions(context_id, &mut comp);
        let action = Self::build_composing_action(
            context_id,
            comp_id,
            &comp,
            Some(committed),
            &cfg,
        );
        self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Composing(comp);
        Ok(action)
    }

    pub fn is_direct_mode(&self, context_id: &str) -> bool {
        self.contexts
            .get(context_id)
            .is_some_and(|ctx| ctx.direct_mode)
    }

    pub fn set_direct_mode(&mut self, context_id: &str, direct: bool) -> IbusAction {
        self.ensure_active_context(context_id);
        self.session.cancel();
        let ctx = self.contexts.get_mut(context_id).unwrap();
        let committed = match &mut ctx.mode {
            ContextMode::Composing(comp) => {
                let s = comp.buf.finish();
                (!s.is_empty()).then_some(s)
            }
            ContextMode::Converting(conv) => {
                Some(Self::converting_selected_full_text(conv, conv.selected))
            }
            ContextMode::Idle => None,
        };
        if let Some(ref c) = committed {
            ctx.append_context(c);
        }
        ctx.mode = ContextMode::Idle;
        ctx.clear_zero_query();
        ctx.last_chain_surface = None;
        ctx.direct_mode = direct;
        let mut act = self.empty_action(context_id, true, committed);
        act.dismiss_ui = true;
        act
    }

    pub fn toggle_direct_mode(&mut self, context_id: &str) -> IbusAction {
        let next = !self.is_direct_mode(context_id);
        self.set_direct_mode(context_id, next)
    }

    /// Unloads heavy idle Stage-2 models when all input contexts have been Idle for `idle_secs`.
    pub fn maybe_unload_idle_models(&mut self, idle_secs: u64) -> bool {
        let all_idle = self
            .contexts
            .values()
            .all(|ctx| matches!(ctx.mode, ContextMode::Idle));
        if all_idle {
            self.session.maybe_unload_idle_v2(idle_secs)
        } else {
            false
        }
    }

    /// IBus/X11 keysym adapter delegating immediately to the OS-agnostic `process_ime_key`.
    pub fn process_key_event(
        &mut self,
        context_id: &str,
        keyval: u32,
        _keycode: u32,
        state: u32,
    ) -> Result<IbusAction, String> {
        let (key, mods) = ibus_event_to_ime_key(keyval, state);
        self.process_ime_key(context_id, key, mods)
    }

    /// Canonical OS-agnostic key event entrypoint shared by Linux (IBus), Windows (TSF),
    /// and future macOS (IMK) frontends. All IME state-machine transitions live inside
    /// `kaeru_engine::InputKeyFsm` + this bridge; OS adapters only translate keys,
    /// supply surrounding text, and render the returned `IbusAction`.
    pub fn process_ime_key(
        &mut self,
        context_id: &str,
        key: ImeKey,
        mods: ImeModifiers,
    ) -> Result<IbusAction, String> {
        if mods.is_release || mods.super_or_meta {
            return Ok(self.empty_action(context_id, false, None));
        }
        self.ensure_active_context(context_id);
        if let Some(ctx) = self.contexts.get_mut(context_id) {
            if ctx
                .zero_query_expires_at
                .is_some_and(|exp| std::time::Instant::now() >= exp)
            {
                ctx.clear_zero_query();
            }
        }
        let (purpose_sensitive, direct_mode, mode_kind) = {
            let ctx = self.contexts.get(context_id).unwrap();
            let mk = match &ctx.mode {
                ContextMode::Idle => {
                    if !ctx.zero_query_preds.is_empty() {
                        InputModeKind::ZeroQuery {
                            expanded: ctx.zero_query_expanded,
                        }
                    } else {
                        InputModeKind::Idle
                    }
                }
                ContextMode::Composing(c) => InputModeKind::Composing {
                    has_predictions: !c.predictions.is_empty(),
                    temp_ascii: c.temp_ascii,
                },
                ContextMode::Converting(_) => InputModeKind::Converting,
            };
            (ctx.purpose_sensitive, ctx.direct_mode, mk)
        };
        // Hot-reload settings on every new Idle/ZeroQuery keystroke (<2us stat) so changes made in
        // kaeru-settings apply immediately without needing focus_in or re-selecting IBus!
        if matches!(mode_kind, InputModeKind::Idle | InputModeKind::ZeroQuery { .. })
            && !purpose_sensitive
        {
            self.reload_config_if_changed();
        }

        let cfg = self.config.get().clone();
        let toggle_ascii_key = cfg.toggle_ascii_key;
        let cmd = InputKeyFsm::decide(
            mode_kind,
            key,
            mods,
            direct_mode,
            purpose_sensitive,
            toggle_ascii_key,
        );

        match cmd {
            InputCommand::PassThrough { clear_idle_context } => {
                if clear_idle_context {
                    if let Some(ctx) = self.contexts.get_mut(context_id) {
                        ctx.left_context.clear();
                        ctx.right_context.clear();
                        ctx.last_conv_record = None;
                        ctx.pending_retro_fix = None;
                        ctx.last_chain_surface = None;
                    }
                    self.session.clear_v2_commit_chain();
                }
                Ok(self.empty_action(context_id, false, None))
            }
            InputCommand::ToggleDirectMode => Ok(self.toggle_direct_mode(context_id)),
            InputCommand::SetDirectMode(direct) => Ok(self.set_direct_mode(context_id, direct)),
            InputCommand::ApplyRetroFix => Ok(self
                .apply_pending_retro_fix(context_id)
                .unwrap_or_else(|| self.empty_action(context_id, false, None))),
            InputCommand::CommitLiteral(lit) => {
                if let Some(ctx) = self.contexts.get_mut(context_id) {
                    ctx.clear_zero_query();
                    ctx.append_context(lit);
                    ctx.last_chain_surface = None;
                }
                let mut act = self.empty_action(context_id, true, Some(lit.to_string()));
                act.dismiss_ui = true;
                Ok(act)
            }
            InputCommand::IdleReconvert => {
                if let Some(ctx) = self.contexts.get_mut(context_id) {
                    ctx.clear_zero_query();
                }
                Ok(self.empty_action(context_id, false, None))
            }
            InputCommand::ZeroQueryAccept => {
                let (selected_text, private) = {
                    let ctx = self.contexts.get(context_id).unwrap();
                    if ctx.zero_query_preds.is_empty() {
                        return Ok(self.empty_action(context_id, false, None));
                    }
                    let idx = ctx
                        .zero_query_selected
                        .unwrap_or(0)
                        .min(ctx.zero_query_preds.len() - 1);
                    (ctx.zero_query_preds[idx].clone(), ctx.hint_private)
                };
                let reading = if private {
                    String::new()
                } else {
                    let r = self.session.reading_for_surface(&selected_text);
                    if r.is_empty() {
                        selected_text.clone()
                    } else {
                        r
                    }
                };
                {
                    let ctx = self.contexts.get_mut(context_id).unwrap();
                    ctx.clear_zero_query();
                    ctx.append_context(&selected_text);
                }
                self.record_commit_side_effects(
                    context_id,
                    Some(&reading),
                    &selected_text,
                    !private,
                );
                Ok(self.finish_commit_to_idle(context_id, selected_text))
            }
            InputCommand::ZeroQueryStep(delta) => {
                {
                    let ctx = self.contexts.get_mut(context_id).unwrap();
                    if ctx.zero_query_preds.is_empty() {
                        return Ok(self.empty_action(context_id, false, None));
                    }
                    let len = ctx.zero_query_preds.len() as isize;
                    let next = if !ctx.zero_query_expanded {
                        0usize
                    } else {
                        let cur = ctx.zero_query_selected.unwrap_or(0) as isize;
                        (cur + delta).rem_euclid(len) as usize
                    };
                    ctx.zero_query_expanded = true;
                    ctx.zero_query_selected = Some(next);
                    ctx.zero_query_expires_at = Some(
                        std::time::Instant::now()
                            + std::time::Duration::from_millis(u64::from(ZERO_QUERY_TTL_MS)),
                    );
                }
                Ok(self.build_zero_query_action(context_id, None))
            }
            InputCommand::ZeroQueryDismiss {
                pass_through,
                clear_idle_context,
            } => {
                if let Some(ctx) = self.contexts.get_mut(context_id) {
                    ctx.clear_zero_query();
                    if clear_idle_context {
                        ctx.left_context.clear();
                        ctx.right_context.clear();
                        ctx.last_conv_record = None;
                        ctx.pending_retro_fix = None;
                        ctx.last_chain_surface = None;
                    }
                }
                if clear_idle_context {
                    self.session.clear_v2_commit_chain();
                }
                let mut act = self.empty_action(context_id, !pass_through, None);
                act.dismiss_ui = true;
                Ok(act)
            }
            InputCommand::StartComposing(ch) => {
                let comp_id = {
                    let ctx = self.contexts.get_mut(context_id).unwrap();
                    ctx.clear_zero_query();
                    ctx.composition_id = ctx.composition_id.wrapping_add(1);
                    ctx.composition_id
                };
                let mut comp = Self::new_composing_state_for_char(ch, cfg.auto_ascii_enabled);
                self.refresh_predictions(context_id, &mut comp);
                let action =
                    Self::build_composing_action(context_id, comp_id, &comp, None, &cfg);
                self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Composing(comp);
                Ok(action)
            }
            InputCommand::ComposingEscape => {
                let ContextMode::Composing(mut comp) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                self.session.engine.cancel_current();
                if comp.selected_pred.is_some() {
                    comp.selected_pred = None;
                    let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                    let action =
                        Self::build_composing_action(context_id, comp_id, &comp, None, &cfg);
                    self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Composing(comp);
                    return Ok(action);
                }
                self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Idle;
                Ok(self.empty_action(context_id, true, None))
            }
            InputCommand::ComposingBackspace => {
                let ContextMode::Composing(mut comp) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                self.session.engine.cancel_current();
                if comp.selected_pred.is_some() {
                    comp.selected_pred = None;
                    let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                    let action =
                        Self::build_composing_action(context_id, comp_id, &comp, None, &cfg);
                    self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Composing(comp);
                    return Ok(action);
                }
                comp.buf.backspace();
                if comp.buf.is_empty() {
                    self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Idle;
                    Ok(self.empty_action(context_id, true, None))
                } else {
                    self.refresh_predictions(context_id, &mut comp);
                    let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                    let action =
                        Self::build_composing_action(context_id, comp_id, &comp, None, &cfg);
                    self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Composing(comp);
                    Ok(action)
                }
            }
            InputCommand::ComposingDelete => {
                let ContextMode::Composing(mut comp) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                self.session.engine.cancel_current();
                comp.selected_pred = None;
                comp.live_converted_text = None;
                comp.live_converted_reading.clear();
                let deleted = comp.buf.delete();
                if comp.buf.is_empty() {
                    self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Idle;
                    Ok(self.empty_action(context_id, true, None))
                } else {
                    if deleted {
                        self.refresh_predictions(context_id, &mut comp);
                    }
                    let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                    let action =
                        Self::build_composing_action(context_id, comp_id, &comp, None, &cfg);
                    self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Composing(comp);
                    Ok(action)
                }
            }
            InputCommand::ComposingMoveCursor(delta) => {
                let ContextMode::Composing(mut comp) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                comp.selected_pred = None;
                comp.live_converted_text = None;
                comp.live_converted_reading.clear();
                comp.buf.move_cursor(delta);
                let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                let action =
                    Self::build_composing_action(context_id, comp_id, &comp, None, &cfg);
                self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Composing(comp);
                Ok(action)
            }
            InputCommand::ComposingHome => {
                let ContextMode::Composing(mut comp) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                comp.selected_pred = None;
                comp.live_converted_text = None;
                comp.live_converted_reading.clear();
                comp.buf.move_home();
                let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                let action =
                    Self::build_composing_action(context_id, comp_id, &comp, None, &cfg);
                self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Composing(comp);
                Ok(action)
            }
            InputCommand::ComposingEnd => {
                let ContextMode::Composing(mut comp) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                comp.selected_pred = None;
                comp.live_converted_text = None;
                comp.live_converted_reading.clear();
                comp.buf.move_end();
                let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                let action =
                    Self::build_composing_action(context_id, comp_id, &comp, None, &cfg);
                self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Composing(comp);
                Ok(action)
            }
            InputCommand::ComposingEnter => {
                let ContextMode::Composing(mut comp) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                self.session.engine.cancel_current();
                let raw_ascii = comp.buf.raw_ascii().to_string();
                let raw_reading = comp.buf.finish();
                let (left_ctx, private) = {
                    let ctx = self.contexts.get(context_id).unwrap();
                    (ctx.left_context.clone(), ctx.hint_private)
                };
                let (committed, should_learn) = if let Some(idx) = comp.selected_pred {
                    (
                        Self::selected_pred_preview(&comp, idx)
                            .unwrap_or_else(|| raw_reading.clone()),
                        !comp.temp_ascii || comp.temp_ascii_mixed_mode,
                    )
                } else if comp.temp_ascii {
                    (raw_reading.clone(), false)
                } else if cfg.live_conversion_enabled && self.session.is_v2() && !private {
                    if let Some(live) = comp
                        .live_converted_text
                        .filter(|_| raw_reading == comp.live_converted_reading)
                    {
                        let learn = live != raw_reading;
                        (live, learn)
                    } else if raw_reading.chars().count() >= 2 {
                        let live_cands = self.session.live_convert_v2_with_raw_ascii(
                            &raw_reading,
                            &raw_ascii,
                            &left_ctx,
                            private,
                            &cfg.user_dictionary,
                        );
                        let live = live_cands
                            .into_iter()
                            .next()
                            .unwrap_or_else(|| raw_reading.clone());
                        let learn = live != raw_reading;
                        (live, learn)
                    } else {
                        (raw_reading.clone(), false)
                    }
                } else {
                    (raw_reading.clone(), false)
                };
                let ctx = self.contexts.get_mut(context_id).unwrap();
                ctx.append_context(&committed);
                ctx.mode = ContextMode::Idle;
                self.record_commit_side_effects(
                    context_id,
                    Some(&raw_reading),
                    &committed,
                    should_learn,
                );
                self.maybe_record_compound_suggestion(context_id, &raw_reading, &committed);
                Ok(self.finish_commit_to_idle(context_id, committed))
            }
            InputCommand::ComposingTabAccept => {
                let ContextMode::Composing(mut comp) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                if comp.temp_ascii {
                    if comp.temp_ascii_mixed_mode && !comp.predictions.is_empty() {
                        self.session.engine.cancel_current();
                        let idx = comp
                            .selected_pred
                            .unwrap_or(0)
                            .min(comp.predictions.len() - 1);
                        let committed = comp.predictions[idx].clone();
                        let raw_reading = comp.buf.finish();
                        {
                            let ctx = self.contexts.get_mut(context_id).unwrap();
                            ctx.append_context(&committed);
                            ctx.mode = ContextMode::Idle;
                        }
                        self.record_commit_side_effects(
                            context_id,
                            Some(&raw_reading),
                            &committed,
                            true,
                        );
                        self.maybe_record_compound_suggestion(
                            context_id,
                            &raw_reading,
                            &committed,
                        );
                        return Ok(self.finish_commit_to_idle(context_id, committed));
                    }
                    if !comp.predictions.is_empty()
                        && (cfg.inline_prediction_enabled || comp.selected_pred.is_some())
                    {
                        self.session.engine.cancel_current();
                        let idx = comp
                            .selected_pred
                            .unwrap_or(0)
                            .min(comp.predictions.len() - 1);
                        let word = comp.predictions[idx].clone();
                        comp.buf.replace_current_word_before_cursor(&word);
                        comp.predictions.clear();
                        comp.selected_pred = None;
                        comp.temp_ascii_mixed_mode = false;
                        comp.pred_reading = comp.buf.display_text();
                        let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                        let action =
                            Self::build_composing_action(context_id, comp_id, &comp, None, &cfg);
                        self.contexts.get_mut(context_id).unwrap().mode =
                            ContextMode::Composing(comp);
                        return Ok(action);
                    }
                    let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                    let action =
                        Self::build_composing_action(context_id, comp_id, &comp, None, &cfg);
                    self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Composing(comp);
                    return Ok(action);
                }
                if cfg.inline_prediction_enabled
                    && !cfg.prediction_enabled
                    && !comp.predictions.is_empty()
                {
                    self.session.engine.cancel_current();
                    let idx = comp
                        .selected_pred
                        .unwrap_or(0)
                        .min(comp.predictions.len() - 1);
                    let committed = comp.predictions[idx].clone();
                    let raw_reading = comp.buf.finish();
                    {
                        let ctx = self.contexts.get_mut(context_id).unwrap();
                        ctx.append_context(&committed);
                        ctx.mode = ContextMode::Idle;
                    }
                    self.record_commit_side_effects(
                        context_id,
                        Some(&raw_reading),
                        &committed,
                        true,
                    );
                    self.maybe_record_compound_suggestion(context_id, &raw_reading, &committed);
                    return Ok(self.finish_commit_to_idle(context_id, committed));
                }
                if !comp.predictions.is_empty() {
                    self.session.engine.cancel_current();
                    comp.live_conv_debounce = false;
                    comp.pred_pause_debounce = false;
                    comp.pred_ai_debounce = false;
                    comp.pred_ai_pending = false;
                    comp.pause_settled = true;
                    let len = comp.predictions.len();
                    let next = match comp.selected_pred {
                        None => 0,
                        Some(i) => (i + 1) % len,
                    };
                    comp.selected_pred = Some(next);
                }
                let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                let action = Self::build_composing_action(context_id, comp_id, &comp, None, &cfg);
                self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Composing(comp);
                Ok(action)
            }
            InputCommand::ComposingCyclePred { reverse } => {
                let ContextMode::Composing(mut comp) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                if !comp.predictions.is_empty() {
                    self.session.engine.cancel_current();
                    comp.live_conv_debounce = false;
                    comp.pred_pause_debounce = false;
                    comp.pred_ai_debounce = false;
                    comp.pred_ai_pending = false;
                    comp.pause_settled = true;
                    let len = comp.predictions.len();
                    let next = match comp.selected_pred {
                        None => {
                            if reverse {
                                len - 1
                            } else {
                                0
                            }
                        }
                        Some(i) => {
                            if reverse {
                                (i + len - 1) % len
                            } else {
                                (i + 1) % len
                            }
                        }
                    };
                    comp.selected_pred = Some(next);
                }
                let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                let action =
                    Self::build_composing_action(context_id, comp_id, &comp, None, &cfg);
                self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Composing(comp);
                Ok(action)
            }
            InputCommand::ComposingStepPredUp => {
                let ContextMode::Composing(mut comp) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                if let Some(i) = comp.selected_pred {
                    comp.selected_pred = if i == 0 { None } else { Some(i - 1) };
                }
                let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                let action =
                    Self::build_composing_action(context_id, comp_id, &comp, None, &cfg);
                self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Composing(comp);
                Ok(action)
            }
            InputCommand::ComposingStepPredDown => {
                let ContextMode::Composing(mut comp) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                self.session.engine.cancel_current();
                comp.live_conv_debounce = false;
                comp.pred_pause_debounce = false;
                comp.pred_ai_debounce = false;
                comp.pred_ai_pending = false;
                comp.pause_settled = true;
                let next = match comp.selected_pred {
                    None => 0,
                    Some(i) => (i + 1) % comp.predictions.len(),
                };
                comp.selected_pred = Some(next);
                let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                let action =
                    Self::build_composing_action(context_id, comp_id, &comp, None, &cfg);
                self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Composing(comp);
                Ok(action)
            }
            InputCommand::ComposingTransform(tf) => {
                let ContextMode::Composing(mut comp) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                self.session.cancel();
                let raw_ascii = comp.buf.raw_ascii().to_string();
                let reading = comp.buf.finish();
                let transformed = apply_kana_transform(tf, &reading, &raw_ascii);
                comp.pred_ai_debounce = false;
                comp.pred_ai_pending = false;
                comp.predictions = vec![transformed];
                comp.selected_pred = Some(0);
                let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                let action =
                    Self::build_composing_action(context_id, comp_id, &comp, None, &cfg);
                self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Composing(comp);
                Ok(action)
            }
            InputCommand::ComposingStartConvert => {
                let ContextMode::Composing(mut comp) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                let raw_ascii = comp.buf.raw_ascii().to_string();
                let reading = comp.buf.finish();
                if reading.trim().is_empty() {
                    self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Idle;
                    return Ok(self.empty_action(context_id, true, None));
                }
                let (left_ctx, combined_context, private, comp_id) = {
                    let ctx = self.contexts.get(context_id).unwrap();
                    (
                        ctx.left_context.clone(),
                        ctx.combined_context(),
                        ctx.hint_private,
                        ctx.composition_id,
                    )
                };
                let cfg = self.config.get().clone();
                if comp.temp_ascii {
                    let mut mixed_cands =
                        if comp.temp_ascii_mixed_mode && !comp.predictions.is_empty() {
                            comp.predictions.clone()
                        } else {
                            self.session.convert_uppercase_mixed(
                                &raw_ascii,
                                &left_ctx,
                                private,
                                &cfg.user_dictionary,
                            )
                        };
                    if !mixed_cands.is_empty() {
                        if !mixed_cands.iter().any(|c| c == &raw_ascii) {
                            mixed_cands.push(raw_ascii.clone());
                        }
                        let candidates_json: Vec<Value> =
                            mixed_cands.iter().map(|t| json!({"text": t})).collect();
                        let conv = ConvertingState {
                            reading,
                            raw_ascii,
                            revision: 0,
                            snapshot: json!({
                                "phase": "base",
                                "detail": "temp_ascii_mixed",
                                "revision": 0,
                                "candidates": candidates_json,
                            }),
                            selected: comp.selected_pred.unwrap_or(0).min(mixed_cands.len() - 1),
                            navigating: false,
                            lookup_visible: true,
                        };
                        let action = Self::build_converting_action(context_id, comp_id, &conv, None);
                        self.contexts.get_mut(context_id).unwrap().mode =
                            ContextMode::Converting(conv);
                        return Ok(action);
                    }
                }
                let (snapshot, revision, already_counted) = if let Some(snap) =
                    comp.live_snapshot.filter(|_| {
                        cfg.prediction_enabled
                            && reading == comp.pred_reading
                            && !comp.pred_ai_debounce
                    }) {
                    (snap, comp.live_revision, comp.live_conversion_counted)
                } else {
                    let snap = self.session.submit_unified_with_raw_ascii(
                        Request {
                            reading: reading.clone(),
                            context: combined_context,
                            kind: InputKind::Normal,
                            private,
                        },
                        &raw_ascii,
                        &cfg.user_dictionary,
                        cfg.prediction_enabled,
                        true,
                    )?;
                    let rev = snap["revision"].as_u64().unwrap_or(0);
                    (snap, rev, false)
                };
                if !private && !already_counted {
                    if snapshot["detail"].as_str() == Some("reranking_pending") {
                        self.stats.record_conversion(None);
                    } else {
                        let us = snapshot["total_us"]
                            .as_u64()
                            .or_else(|| snapshot["base_us"].as_u64())
                            .unwrap_or(0);
                        self.stats.record_conversion(Some(us));
                        self.stats.flush_if_dirty();
                    }
                }
                let conv = ConvertingState {
                    reading,
                    raw_ascii,
                    revision,
                    snapshot,
                    selected: if self.session.is_v2() {
                        0
                    } else {
                        comp.selected_pred.unwrap_or(0)
                    },
                    navigating: false,
                    lookup_visible: !cfg.show_candidates_on_second_space || key == ImeKey::Down,
                };
                let action = Self::build_converting_action(context_id, comp_id, &conv, None);
                self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Converting(conv);
                Ok(action)
            }
            InputCommand::ComposingAppendChar(ch) => {
                let ContextMode::Composing(mut comp) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                if let Some(idx) = comp.selected_pred {
                    if let Some(committed) = Self::selected_pred_preview(&comp, idx) {
                        let raw_reading = comp.buf.finish();
                        self.session.engine.cancel_current();
                        let comp_id = {
                            let ctx = self.contexts.get_mut(context_id).unwrap();
                            ctx.append_context(&committed);
                            ctx.composition_id = ctx.composition_id.wrapping_add(1);
                            ctx.composition_id
                        };
                        self.record_commit_side_effects(
                            context_id,
                            Some(&raw_reading),
                            &committed,
                            !comp.temp_ascii || comp.temp_ascii_mixed_mode,
                        );
                        let mut next_comp =
                            Self::new_composing_state_for_char(ch, cfg.auto_ascii_enabled);
                        self.refresh_predictions(context_id, &mut next_comp);
                        let action = Self::build_composing_action(
                            context_id,
                            comp_id,
                            &next_comp,
                            Some(committed),
                            &cfg,
                        );
                        self.contexts.get_mut(context_id).unwrap().mode =
                            ContextMode::Composing(next_comp);
                        return Ok(action);
                    }
                }
                if comp.temp_ascii {
                    comp.buf.push_raw_ascii(ch);
                } else {
                    comp.buf.push_char(ch);
                    if cfg.auto_ascii_enabled
                        && kaeru_engine::is_auto_ascii_trigger(comp.buf.raw_ascii())
                    {
                        comp.temp_ascii = true;
                        let raw = comp.buf.raw_ascii().to_string();
                        comp.buf = PreeditBuffer::from_raw_ascii(raw);
                    }
                }
                self.refresh_predictions(context_id, &mut comp);
                let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                let action =
                    Self::build_composing_action(context_id, comp_id, &comp, None, &cfg);
                self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Composing(comp);
                Ok(action)
            }
            InputCommand::ComposingInsertSpace => {
                let ContextMode::Composing(mut comp) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                if let Some(idx) = comp.selected_pred {
                    if !comp.temp_ascii_mixed_mode {
                        if let Some(word) = comp.predictions.get(idx).cloned() {
                            comp.buf.replace_current_word_before_cursor(&word);
                        }
                    }
                }
                comp.buf.push_raw_ascii(' ');
                self.refresh_predictions(context_id, &mut comp);
                let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                let action =
                    Self::build_composing_action(context_id, comp_id, &comp, None, &cfg);
                self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Composing(comp);
                Ok(action)
            }
            InputCommand::ComposingKeep => {
                let ContextMode::Composing(comp) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                Ok(Self::build_composing_action(
                    context_id,
                    comp_id,
                    &comp,
                    None,
                    &cfg,
                ))
            }
            InputCommand::ConvertingCancelToComposing => {
                let ContextMode::Converting(conv) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                self.session.cancel();
                let mut comp = ComposingState {
                    buf: PreeditBuffer::from_kana(conv.reading),
                    ..ComposingState::default()
                };
                self.refresh_predictions(context_id, &mut comp);
                let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                let action =
                    Self::build_composing_action(context_id, comp_id, &comp, None, &cfg);
                self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Composing(comp);
                Ok(action)
            }
            InputCommand::ConvertingCursorStep(delta) => Ok(self.cursor_step(context_id, delta)),
            InputCommand::ConvertingPageStep(delta) => Ok(self.page_step(context_id, delta)),
            InputCommand::ConvertingSelectNumber(page_idx) => {
                let lookup_vis = matches!(
                    self.contexts.get(context_id).map(|c| &c.mode),
                    Some(ContextMode::Converting(conv)) if conv.lookup_visible
                );
                if lookup_vis {
                    self.candidate_clicked(context_id, page_idx)
                } else {
                    let ch = char::from_digit((page_idx + 1) as u32, 10).unwrap_or('1');
                    self.converting_commit_and_start(context_id, ch)
                }
            }
            InputCommand::ConvertingDeleteHistory => {
                let ContextMode::Converting(mut conv) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                let detail = conv.snapshot["detail"].as_str().unwrap_or("").to_string();
                let focused_seg = conv.snapshot["focused_segment"].as_u64().unwrap_or(0) as usize;
                let total = Self::converting_candidate_count(&conv);
                let idx = conv.selected.min(total.saturating_sub(1));
                let (del_reading, del_surface) = if detail == "segment_editing" {
                    if let Some(seg) = conv.snapshot["segments"]
                        .as_array()
                        .and_then(|s| s.get(focused_seg))
                    {
                        let r = seg["reading"].as_str().unwrap_or(&conv.reading).to_string();
                        let s = seg["candidates"]
                            .as_array()
                            .and_then(|c| c.get(idx))
                            .and_then(|c| c["text"].as_str())
                            .unwrap_or("")
                            .to_string();
                        (r, s)
                    } else {
                        (
                            conv.reading.clone(),
                            Self::converting_selected_full_text(&conv, idx),
                        )
                    }
                } else {
                    (
                        conv.reading.clone(),
                        Self::converting_selected_full_text(&conv, idx),
                    )
                };
                if !del_surface.is_empty() {
                    let _ = self.session.delete_learning_entry(&del_reading, &del_surface);
                }
                if detail == "segment_editing" {
                    if let Some(segs) = conv.snapshot["segments"].as_array_mut() {
                        if let Some(seg) = segs.get_mut(focused_seg) {
                            if let Some(cands) = seg["candidates"].as_array_mut() {
                                if cands.len() > 1 && idx < cands.len() {
                                    cands.remove(idx);
                                    let next_idx = idx.min(cands.len() - 1);
                                    let next_text = cands[next_idx]["text"]
                                        .as_str()
                                        .unwrap_or("")
                                        .to_string();
                                    seg["selected_index"] = json!(next_idx);
                                    seg["selected_text"] = json!(next_text);
                                    conv.selected = next_idx;
                                }
                            }
                        }
                    }
                }
                if let Some(top_cands) = conv.snapshot["candidates"].as_array_mut() {
                    if top_cands.len() > 1 && idx < top_cands.len() {
                        top_cands.remove(idx);
                        conv.selected = conv.selected.min(top_cands.len() - 1);
                    }
                }
                conv.navigating = true;
                let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                let action = Self::build_converting_action(context_id, comp_id, &conv, None);
                self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Converting(conv);
                Ok(action)
            }
            InputCommand::ConvertingTransform(tf) => {
                let ContextMode::Converting(mut conv) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                let detail = conv.snapshot["detail"].as_str().unwrap_or("").to_string();
                let focused_seg = conv.snapshot["focused_segment"].as_u64().unwrap_or(0) as usize;
                let is_multi_seg_edit = detail == "segment_editing"
                    && conv.snapshot["segments"]
                        .as_array()
                        .is_some_and(|a| a.len() > 1 && focused_seg < a.len());
                if is_multi_seg_edit {
                    let seg_reading = conv.snapshot["segments"][focused_seg]["reading"]
                        .as_str()
                        .unwrap_or("")
                        .to_string();
                    let transformed = apply_kana_transform(tf, &seg_reading, "");
                    if !transformed.is_empty() {
                        if let Some(seg) = conv
                            .snapshot
                            .get_mut("segments")
                            .and_then(|s| s.as_array_mut())
                            .and_then(|a| a.get_mut(focused_seg))
                        {
                            seg["selected_text"] = json!(transformed);
                            seg["selected_index"] = json!(0);
                            if let Some(cands) = seg["candidates"].as_array_mut() {
                                cands.retain(|c| c["text"].as_str() != Some(&transformed));
                                cands.insert(
                                    0,
                                    json!({ "text": transformed, "source": "literal" }),
                                );
                            }
                        }
                        if let Some(segs) = conv.snapshot["segments"].as_array().cloned() {
                            let prefix: String = segs[..focused_seg]
                                .iter()
                                .filter_map(|s| s["selected_text"].as_str())
                                .collect();
                            let suffix: String = segs[focused_seg + 1..]
                                .iter()
                                .filter_map(|s| s["selected_text"].as_str())
                                .collect();
                            let rebuilt: Vec<Value> = segs[focused_seg]["candidates"]
                                .as_array()
                                .map(|arr| {
                                    arr.iter()
                                        .filter_map(|c| {
                                            let t = c["text"].as_str()?;
                                            Some(json!({
                                                "text": format!("{prefix}{t}{suffix}"),
                                                "source": c["source"].as_str().unwrap_or("literal"),
                                            }))
                                        })
                                        .collect()
                                })
                                .unwrap_or_default();
                            if !rebuilt.is_empty() {
                                conv.snapshot["candidates"] = json!(rebuilt);
                            }
                        }
                        conv.selected = 0;
                        conv.navigating = true;
                        let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                        let action =
                            Self::build_converting_action(context_id, comp_id, &conv, None);
                        self.contexts.get_mut(context_id).unwrap().mode =
                            ContextMode::Converting(conv);
                        return Ok(action);
                    }
                }
                self.session.cancel();
                let transformed = apply_kana_transform(tf, &conv.reading, &conv.raw_ascii);
                let mut comp = ComposingState {
                    buf: PreeditBuffer::from_kana(conv.reading),
                    predictions: vec![transformed],
                    selected_pred: Some(0),
                    ..ComposingState::default()
                };
                comp.pred_ai_debounce = false;
                let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                let action =
                    Self::build_composing_action(context_id, comp_id, &comp, None, &cfg);
                self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Composing(comp);
                Ok(action)
            }
            InputCommand::ConvertingSegmentResize(delta) => {
                let ContextMode::Converting(conv) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                let focused = conv.snapshot["focused_segment"].as_u64().unwrap_or(0) as usize;
                let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                let Ok(next_snap) = self.session.resize_selected_segment(
                    conv.revision,
                    focused,
                    delta,
                    Some(conv.selected),
                ) else {
                    return Ok(Self::build_converting_action(
                        context_id, comp_id, &conv, None,
                    ));
                };
                let next_rev = next_snap["revision"].as_u64().unwrap_or(conv.revision);
                let selected = next_snap["selected_index"].as_u64().unwrap_or(0) as usize;
                let new_conv = ConvertingState {
                    reading: conv.reading,
                    raw_ascii: conv.raw_ascii,
                    revision: next_rev,
                    snapshot: next_snap,
                    selected,
                    navigating: true,
                    lookup_visible: conv.lookup_visible,
                };
                let action = Self::build_converting_action(context_id, comp_id, &new_conv, None);
                self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Converting(new_conv);
                Ok(action)
            }
            InputCommand::ConvertingSegmentFocus(step) => {
                let ContextMode::Converting(conv) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                let focused = conv.snapshot["focused_segment"].as_u64().unwrap_or(0) as usize;
                let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                let seg_len = conv.snapshot["candidate_segments"]
                    .get(conv.selected)
                    .and_then(|v| v.as_array())
                    .or_else(|| conv.snapshot["segments"].as_array())
                    .map_or(0, |arr| arr.len());
                if seg_len <= 1 {
                    return Ok(Self::build_converting_action(
                        context_id, comp_id, &conv, None,
                    ));
                }
                let target = (focused as isize + step).rem_euclid(seg_len as isize) as usize;
                let next_snap = self.session.select_segment(
                    conv.revision,
                    target,
                    None,
                    Some(conv.selected),
                )?;
                let next_rev = next_snap["revision"].as_u64().unwrap_or(conv.revision);
                let selected = next_snap["selected_index"].as_u64().unwrap_or(0) as usize;
                let new_conv = ConvertingState {
                    reading: conv.reading,
                    raw_ascii: conv.raw_ascii,
                    revision: next_rev,
                    snapshot: next_snap,
                    selected,
                    navigating: true,
                    lookup_visible: conv.lookup_visible,
                };
                let action = Self::build_converting_action(context_id, comp_id, &new_conv, None);
                self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Converting(new_conv);
                Ok(action)
            }
            InputCommand::ConvertingCommit => {
                let ContextMode::Converting(conv) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                let selected_text = Self::converting_selected_full_text(&conv, conv.selected);
                let committed = match self.session.commit(conv.revision, &selected_text) {
                    Ok(val) => val["text"]
                        .as_str()
                        .unwrap_or(&selected_text)
                        .to_string(),
                    Err(_) => {
                        self.session.cancel();
                        selected_text.clone()
                    }
                };
                let before_this = self
                    .contexts
                    .get(context_id)
                    .map(|c| c.left_context.clone())
                    .unwrap_or_default();
                let alts: Vec<String> = conv.snapshot["candidates"]
                    .as_array()
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|c| c["text"].as_str().map(str::to_owned))
                            .take(6)
                            .collect()
                    })
                    .unwrap_or_default();
                let ctx = self.contexts.get_mut(context_id).unwrap();
                ctx.append_context(&committed);
                ctx.mode = ContextMode::Idle;
                self.record_commit_side_effects(context_id, None, &committed, false);
                self.maybe_record_compound_suggestion(context_id, &conv.reading, &committed);
                self.update_retroactive_fix_state(
                    context_id,
                    &before_this,
                    &conv.reading,
                    &committed,
                    alts,
                );
                Ok(self.finish_commit_to_idle(context_id, committed))
            }
            InputCommand::ConvertingCommitAndStart(ch) => {
                self.converting_commit_and_start(context_id, ch)
            }
            InputCommand::ConvertingKeep => {
                let ContextMode::Converting(conv) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                Ok(Self::build_converting_action(
                    context_id, comp_id, &conv, None,
                ))
            }
        }
    }

    /// Re-converts previously committed / selected text back into a conversion candidate menu.
    pub fn reconvert(&mut self, context_id: &str, selected_text: &str) -> Result<IbusAction, String> {
        self.ensure_active_context(context_id);
        let trimmed = selected_text.trim();
        if trimmed.is_empty() {
            return Ok(self.empty_action(context_id, false, None));
        }
        let purpose_sensitive = self
            .contexts
            .get(context_id)
            .is_some_and(|c| c.purpose_sensitive);
        if purpose_sensitive {
            return Ok(self.empty_action(context_id, false, None));
        }
        let reading = self.session.reading_for_surface(trimmed);
        if reading.trim().is_empty() {
            return Ok(self.empty_action(context_id, false, None));
        }
        let (combined_context, private, comp_id) = {
            let ctx = self.contexts.get_mut(context_id).unwrap();
            ctx.composition_id = ctx.composition_id.wrapping_add(1);
            (ctx.combined_context(), ctx.hint_private, ctx.composition_id)
        };
        let cfg = self.config.get().clone();
        let snap = self.session.submit_unified_with_raw_ascii(
            Request {
                reading: reading.clone(),
                context: combined_context,
                kind: InputKind::Normal,
                private,
            },
            "",
            &cfg.user_dictionary,
            false,
            true,
        )?;
        let rev = snap["revision"].as_u64().unwrap_or(0);
        let conv = ConvertingState {
            reading,
            raw_ascii: String::new(),
            revision: rev,
            snapshot: snap,
            selected: 0,
            navigating: false,
            lookup_visible: true,
        };
        let action = Self::build_converting_action(context_id, comp_id, &conv, None);
        self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Converting(conv);
        Ok(action)
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum StdioCommand {
    /// OS-agnostic key event carrying `kaeru_engine::{ImeKey, ImeModifiers}` directly
    /// (used by Windows TSF and future macOS IMK; zero X11/IBus keysym coupling).
    ImeKeyEvent {
        #[serde(default = "default_context_id")]
        context_id: String,
        key: ImeKey,
        #[serde(default)]
        mods: ImeModifiers,
    },
    /// Legacy/IBus X11 keysym event (kept for `ibus-stdio` and existing CLI/E2E harnesses).
    KeyEvent {
        #[serde(default = "default_context_id")]
        context_id: String,
        keyval: u32,
        #[serde(default)]
        keycode: u32,
        #[serde(default)]
        state: u32,
    },
    Poll {
        #[serde(default = "default_context_id")]
        context_id: String,
    },
    FocusIn {
        #[serde(default = "default_context_id")]
        context_id: String,
    },
    FocusOut {
        #[serde(default = "default_context_id")]
        context_id: String,
    },
    Reset {
        #[serde(default = "default_context_id")]
        context_id: String,
    },
    SetContentType {
        #[serde(default = "default_context_id")]
        context_id: String,
        purpose: u32,
        #[serde(default)]
        hints: u32,
    },
    SetSurroundingText {
        #[serde(default = "default_context_id")]
        context_id: String,
        text: String,
        cursor_pos: u32,
    },
    CandidateClicked {
        #[serde(default = "default_context_id")]
        context_id: String,
        index: usize,
    },
    PageUp {
        #[serde(default = "default_context_id")]
        context_id: String,
    },
    PageDown {
        #[serde(default = "default_context_id")]
        context_id: String,
    },
    CursorUp {
        #[serde(default = "default_context_id")]
        context_id: String,
    },
    CursorDown {
        #[serde(default = "default_context_id")]
        context_id: String,
    },
    Reconvert {
        #[serde(default = "default_context_id")]
        context_id: String,
        text: String,
    },
    History {
        enabled: bool,
    },
    Status,
    Shutdown,
}

fn default_context_id() -> String {
    "default".to_string()
}

/// Dispatches a single JSON-encoded `StdioCommand` against `bridge`.
/// Returns `Ok(None)` on `Shutdown`, `Ok(Some(value))` for all other commands.
/// Shared by `ibus-stdio` (Linux/CLI) and `tsf-server` (Windows Named Pipe).
pub fn handle_stdio_command_json(
    bridge: &mut IbusBridge,
    text: &str,
) -> Result<Option<Value>, String> {
    let cmd: StdioCommand =
        serde_json::from_str(text).map_err(|e| format!("invalid ibus-stdio command: {e}"))?;
    let response = match cmd {
        StdioCommand::ImeKeyEvent {
            context_id,
            key,
            mods,
        } => serde_json::to_value(bridge.process_ime_key(&context_id, key, mods)?).unwrap(),
        StdioCommand::KeyEvent {
            context_id,
            keyval,
            keycode,
            state,
        } => serde_json::to_value(bridge.process_key_event(
            &context_id,
            keyval,
            keycode,
            state,
        )?)
        .unwrap(),
        StdioCommand::Poll { context_id } => {
            serde_json::to_value(bridge.poll(&context_id)?).unwrap()
        }
        StdioCommand::FocusIn { context_id } => {
            serde_json::to_value(bridge.focus_in(&context_id)).unwrap()
        }
        StdioCommand::FocusOut { context_id } => {
            serde_json::to_value(bridge.focus_out(&context_id)).unwrap()
        }
        StdioCommand::Reset { context_id } => {
            serde_json::to_value(bridge.reset(&context_id)).unwrap()
        }
        StdioCommand::SetContentType {
            context_id,
            purpose,
            hints,
        } => serde_json::to_value(bridge.set_content_type(&context_id, purpose, hints)).unwrap(),
        StdioCommand::SetSurroundingText {
            context_id,
            text,
            cursor_pos,
        } => {
            bridge.set_surrounding_text(&context_id, &text, cursor_pos);
            json!({"type": "surrounding_ok"})
        }
        StdioCommand::CandidateClicked { context_id, index } => {
            serde_json::to_value(bridge.candidate_clicked(&context_id, index)?).unwrap()
        }
        StdioCommand::PageUp { context_id } => {
            serde_json::to_value(bridge.page_step(&context_id, -1)).unwrap()
        }
        StdioCommand::PageDown { context_id } => {
            serde_json::to_value(bridge.page_step(&context_id, 1)).unwrap()
        }
        StdioCommand::CursorUp { context_id } => {
            serde_json::to_value(bridge.cursor_step(&context_id, -1)).unwrap()
        }
        StdioCommand::CursorDown { context_id } => {
            serde_json::to_value(bridge.cursor_step(&context_id, 1)).unwrap()
        }
        StdioCommand::Reconvert { context_id, text } => {
            serde_json::to_value(bridge.reconvert(&context_id, &text)?).unwrap()
        }
        StdioCommand::History { enabled } => {
            bridge.session.engine.set_history(enabled);
            json!({
                "type": "history",
                "enabled": bridge.session.engine.history_enabled(),
                "entries": bridge.session.engine.history_len(),
            })
        }
        StdioCommand::Status => bridge.session.status(),
        StdioCommand::Shutdown => return Ok(None),
    };
    Ok(Some(response))
}

pub fn run_stdio(session: Session) -> Result<(), String> {
    run_stdio_inner(IbusBridge::new(session))
}

pub fn run_stdio_with_user_config(session: Session) -> Result<(), String> {
    run_stdio_inner(IbusBridge::new_with_user_config(session))
}

fn run_stdio_inner(mut bridge: IbusBridge) -> Result<(), String> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    let ready = json!({
        "type": "ready",
        "protocol": "kaeru-ibus-stdio-v1",
        "status": bridge.session.status(),
    });
    writeln!(stdout, "{ready}").map_err(|e| e.to_string())?;
    stdout.flush().map_err(|e| e.to_string())?;

    let mut reader = BufReader::new(stdin.lock());
    loop {
        let mut line = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            let available = reader.fill_buf().map_err(|e| e.to_string())?;
            if available.is_empty() {
                return Ok(());
            }
            if let Some(pos) = available.iter().position(|&b| b == b'\n') {
                line.extend_from_slice(&available[..=pos]);
                reader.consume(pos + 1);
                break;
            }
            let n = available.len().min(chunk.len());
            chunk[..n].copy_from_slice(&available[..n]);
            reader.consume(n);
            line.extend_from_slice(&chunk[..n]);
            if line.len() > 16 * 1024 {
                return Err("ibus-stdio line exceeds 16 KiB".into());
            }
        }
        let text = std::str::from_utf8(&line)
            .map_err(|_| "ibus-stdio input must be UTF-8")?
            .trim();
        if text.is_empty() {
            continue;
        }
        let Some(response) = handle_stdio_command_json(&mut bridge, text)? else {
            writeln!(stdout, "{}", json!({"type": "shutdown"})).map_err(|e| e.to_string())?;
            stdout.flush().map_err(|e| e.to_string())?;
            return Ok(());
        };
        writeln!(stdout, "{response}").map_err(|e| e.to_string())?;
        stdout.flush().map_err(|e| e.to_string())?;
    }
}

/// Detects whether the Linux host uses a Japanese (JIS 106/109) keyboard layout
/// by inspecting `/etc/default/keyboard` (`XKBLAYOUT`). Returns `"jp"` on JIS hosts
/// so GNOME Wayland preserves the JIS keymap (and the `半角/全角` key as `Zenkaku_Hankaku`
/// instead of falling back to US `grave`), and `"default"` on non-JIS hosts.
pub fn detect_system_xkb_layout() -> &'static str {
    #[cfg(unix)]
    {
        if let Ok(raw) = std::fs::read_to_string("/etc/default/keyboard") {
            for line in raw.lines() {
                let trimmed = line.trim();
                if let Some(rest) = trimmed.strip_prefix("XKBLAYOUT=") {
                    let val = rest.trim().trim_matches('"').trim_matches('\'');
                    if val.split(',').any(|part| part.trim() == "jp") {
                        return "jp";
                    }
                }
            }
        }
    }
    "default"
}

pub fn component_xml(exec_command: &str) -> String {
    component_xml_with_layout(exec_command, detect_system_xkb_layout())
}

pub fn component_xml_with_layout(exec_command: &str, layout: &str) -> String {
    let escaped = exec_command
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let escaped_layout = layout
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<component>
  <name>org.freedesktop.IBus.KaeruIme</name>
  <description>Kaeru IME</description>
  <exec>{escaped}</exec>
  <version>0.1.0</version>
  <author>Kaeru IME</author>
  <license>BSD-3-Clause</license>
  <homepage>https://github.com/yuru-lab/kaeru-ime</homepage>
  <textdomain>kaeru-ime</textdomain>
  <engines>
    <engine>
      <name>kaeru-ime</name>
      <language>ja</language>
      <license>BSD-3-Clause</license>
      <author>Kaeru IME</author>
      <icon>kaeru-settings</icon>
      <icon_prop_key>InputMode</icon_prop_key>
      <symbol>あ</symbol>
      <setup>/usr/bin/kaeru-settings</setup>
      <layout>{escaped_layout}</layout>
      <longname>Kaeru IME</longname>
      <description>Local-first Japanese AI IME</description>
      <rank>0</rank>
    </engine>
  </engines>
</component>
"#
    )
}

#[cfg(unix)]
mod native_ibus {
    use super::*;

    extern "C" {
        fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }

    const RTLD_LAZY: c_int = 1;
    const RTLD_GLOBAL: c_int = 0x100;

    struct IbusFfi {
        ibus_init: unsafe extern "C" fn(),
        ibus_main: unsafe extern "C" fn(),
        ibus_bus_new: unsafe extern "C" fn() -> *mut c_void,
        ibus_bus_is_connected: unsafe extern "C" fn(*mut c_void) -> c_int,
        ibus_bus_get_connection: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
        ibus_bus_register_component: unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int,
        ibus_bus_request_name: unsafe extern "C" fn(*mut c_void, *const c_char, u32) -> u32,
        ibus_component_new: unsafe extern "C" fn(
            *const c_char,
            *const c_char,
            *const c_char,
            *const c_char,
            *const c_char,
            *const c_char,
            *const c_char,
            *const c_char,
        ) -> *mut c_void,
        ibus_engine_desc_new: unsafe extern "C" fn(
            *const c_char,
            *const c_char,
            *const c_char,
            *const c_char,
            *const c_char,
            *const c_char,
            *const c_char,
            *const c_char,
        ) -> *mut c_void,
        ibus_component_add_engine: unsafe extern "C" fn(*mut c_void, *mut c_void),
        ibus_factory_new: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
        ibus_engine_new:
            unsafe extern "C" fn(*const c_char, *const c_char, *mut c_void) -> *mut c_void,
        ibus_text_new_from_string: unsafe extern "C" fn(*const c_char) -> *mut c_void,
        ibus_text_get_text: unsafe extern "C" fn(*mut c_void) -> *const c_char,
        ibus_attr_list_new: unsafe extern "C" fn() -> *mut c_void,
        ibus_attr_underline_new: unsafe extern "C" fn(c_uint, c_uint, c_uint) -> *mut c_void,
        ibus_attr_background_new: unsafe extern "C" fn(c_uint, c_uint, c_uint) -> *mut c_void,
        ibus_attr_foreground_new: unsafe extern "C" fn(c_uint, c_uint, c_uint) -> *mut c_void,
        ibus_attr_list_append: unsafe extern "C" fn(*mut c_void, *mut c_void),
        ibus_text_set_attributes: unsafe extern "C" fn(*mut c_void, *mut c_void),
        ibus_engine_update_preedit_text_with_mode:
            unsafe extern "C" fn(*mut c_void, *mut c_void, c_uint, c_int, c_uint),
        ibus_engine_hide_preedit_text: unsafe extern "C" fn(*mut c_void),
        ibus_engine_commit_text: unsafe extern "C" fn(*mut c_void, *mut c_void),
        ibus_engine_get_surrounding_text:
            unsafe extern "C" fn(*mut c_void, *mut *mut c_void, *mut c_uint, *mut c_uint),
        ibus_engine_delete_surrounding_text: unsafe extern "C" fn(*mut c_void, c_int, c_uint),
        ibus_lookup_table_new: unsafe extern "C" fn(c_uint, c_uint, c_int, c_int) -> *mut c_void,
        ibus_lookup_table_append_candidate: unsafe extern "C" fn(*mut c_void, *mut c_void),
        ibus_engine_update_lookup_table: unsafe extern "C" fn(*mut c_void, *mut c_void, c_int),
        ibus_engine_hide_lookup_table: unsafe extern "C" fn(*mut c_void),
        ibus_prop_list_new: unsafe extern "C" fn() -> *mut c_void,
        ibus_prop_list_append: unsafe extern "C" fn(*mut c_void, *mut c_void),
        ibus_property_new: unsafe extern "C" fn(
            *const c_char,
            c_uint,
            *mut c_void,
            *const c_char,
            *mut c_void,
            c_int,
            c_int,
            c_uint,
            *mut c_void,
        ) -> *mut c_void,
        ibus_property_set_symbol: unsafe extern "C" fn(*mut c_void, *mut c_void),
        ibus_engine_register_properties: unsafe extern "C" fn(*mut c_void, *mut c_void),
        ibus_engine_update_property: unsafe extern "C" fn(*mut c_void, *mut c_void),
        g_signal_connect_data: unsafe extern "C" fn(
            *mut c_void,
            *const c_char,
            *mut c_void,
            *mut c_void,
            *mut c_void,
            c_int,
        ) -> c_ulong,
        g_signal_stop_emission_by_name: unsafe extern "C" fn(*mut c_void, *const c_char),
        g_timeout_add: unsafe extern "C" fn(c_uint, *mut c_void, *mut c_void) -> c_uint,
        g_source_remove: unsafe extern "C" fn(c_uint) -> c_int,
    }

    unsafe impl Send for IbusFfi {}
    unsafe impl Sync for IbusFfi {}

    unsafe fn load_sym<T>(handle: *mut c_void, name: &str) -> Result<T, String> {
        let c_name = CString::new(name).unwrap();
        let ptr = dlsym(handle, c_name.as_ptr());
        if ptr.is_null() {
            return Err(format!("missing symbol {name}"));
        }
        Ok(std::mem::transmute_copy(&ptr))
    }

    unsafe fn load_ibus_ffi() -> Result<IbusFfi, String> {
        let ibus = dlopen(c"libibus-1.0.so.5".as_ptr(), RTLD_LAZY | RTLD_GLOBAL);
        if ibus.is_null() {
            return Err("libibus-1.0.so.5 is not available on this system".into());
        }
        let gobj = dlopen(c"libgobject-2.0.so.0".as_ptr(), RTLD_LAZY | RTLD_GLOBAL);
        if gobj.is_null() {
            return Err("libgobject-2.0.so.0 is not available on this system".into());
        }
        let glib = dlopen(c"libglib-2.0.so.0".as_ptr(), RTLD_LAZY | RTLD_GLOBAL);
        if glib.is_null() {
            return Err("libglib-2.0.so.0 is not available on this system".into());
        }
        Ok(IbusFfi {
            ibus_init: load_sym(ibus, "ibus_init")?,
            ibus_main: load_sym(ibus, "ibus_main")?,
            ibus_bus_new: load_sym(ibus, "ibus_bus_new")?,
            ibus_bus_is_connected: load_sym(ibus, "ibus_bus_is_connected")?,
            ibus_bus_get_connection: load_sym(ibus, "ibus_bus_get_connection")?,
            ibus_bus_register_component: load_sym(ibus, "ibus_bus_register_component")?,
            ibus_bus_request_name: load_sym(ibus, "ibus_bus_request_name")?,
            ibus_component_new: load_sym(ibus, "ibus_component_new")?,
            ibus_engine_desc_new: load_sym(ibus, "ibus_engine_desc_new")?,
            ibus_component_add_engine: load_sym(ibus, "ibus_component_add_engine")?,
            ibus_factory_new: load_sym(ibus, "ibus_factory_new")?,
            ibus_engine_new: load_sym(ibus, "ibus_engine_new")?,
            ibus_text_new_from_string: load_sym(ibus, "ibus_text_new_from_string")?,
            ibus_text_get_text: load_sym(ibus, "ibus_text_get_text")?,
            ibus_attr_list_new: load_sym(ibus, "ibus_attr_list_new")?,
            ibus_attr_underline_new: load_sym(ibus, "ibus_attr_underline_new")?,
            ibus_attr_background_new: load_sym(ibus, "ibus_attr_background_new")?,
            ibus_attr_foreground_new: load_sym(ibus, "ibus_attr_foreground_new")?,
            ibus_attr_list_append: load_sym(ibus, "ibus_attr_list_append")?,
            ibus_text_set_attributes: load_sym(ibus, "ibus_text_set_attributes")?,
            ibus_engine_update_preedit_text_with_mode: load_sym(
                ibus,
                "ibus_engine_update_preedit_text_with_mode",
            )?,
            ibus_engine_hide_preedit_text: load_sym(ibus, "ibus_engine_hide_preedit_text")?,
            ibus_engine_commit_text: load_sym(ibus, "ibus_engine_commit_text")?,
            ibus_engine_get_surrounding_text: load_sym(ibus, "ibus_engine_get_surrounding_text")?,
            ibus_engine_delete_surrounding_text: load_sym(
                ibus,
                "ibus_engine_delete_surrounding_text",
            )?,
            ibus_lookup_table_new: load_sym(ibus, "ibus_lookup_table_new")?,
            ibus_lookup_table_append_candidate: load_sym(
                ibus,
                "ibus_lookup_table_append_candidate",
            )?,
            ibus_engine_update_lookup_table: load_sym(ibus, "ibus_engine_update_lookup_table")?,
            ibus_engine_hide_lookup_table: load_sym(ibus, "ibus_engine_hide_lookup_table")?,
            ibus_prop_list_new: load_sym(ibus, "ibus_prop_list_new")?,
            ibus_prop_list_append: load_sym(ibus, "ibus_prop_list_append")?,
            ibus_property_new: load_sym(ibus, "ibus_property_new")?,
            ibus_property_set_symbol: load_sym(ibus, "ibus_property_set_symbol")?,
            ibus_engine_register_properties: load_sym(ibus, "ibus_engine_register_properties")?,
            ibus_engine_update_property: load_sym(ibus, "ibus_engine_update_property")?,
            g_signal_connect_data: load_sym(gobj, "g_signal_connect_data")?,
            g_signal_stop_emission_by_name: load_sym(gobj, "g_signal_stop_emission_by_name")?,
            g_timeout_add: load_sym(glib, "g_timeout_add")?,
            g_source_remove: load_sym(glib, "g_source_remove")?,
        })
    }

    struct NativeDaemonState {
        ffi: IbusFfi,
        connection: usize,
        engine_seq: u64,
        bridge: IbusBridge,
        pending_timers: HashMap<usize, c_uint>,
    }

    static NATIVE_STATE: OnceLock<Mutex<NativeDaemonState>> = OnceLock::new();

    fn context_id_for_engine(engine: *mut c_void) -> String {
        format!("engine-{:x}", engine as usize)
    }

    unsafe fn apply_action_to_engine(
        ffi: &IbusFfi,
        pending_timers: &mut HashMap<usize, c_uint>,
        engine: *mut c_void,
        action: &IbusAction,
    ) {
        if let Some(old_id) = pending_timers.remove(&(engine as usize)) {
            if old_id != 0 {
                (ffi.g_source_remove)(old_id);
            }
        }
        // Hide stale preedit & lookup BEFORE committing when returning to Idle (canonical ibus-mozc order
        // for GTK4 / Wayland / Chromium / Electron compatibility).
        let hide_preedit_first =
            action.commit_text.is_some() && (!action.preedit.visible || action.preedit.text.is_empty());
        if hide_preedit_first {
            (ffi.ibus_engine_hide_lookup_table)(engine);
            (ffi.ibus_engine_hide_preedit_text)(engine);
        }
        if action.delete_surrounding_chars > 0 {
            let n = action.delete_surrounding_chars as u32;
            (ffi.ibus_engine_delete_surrounding_text)(engine, -(n as c_int), n);
        }
        if let Some(commit) = &action.commit_text {
            if let Ok(c_str) = CString::new(commit.as_str()) {
                let txt = (ffi.ibus_text_new_from_string)(c_str.as_ptr());
                (ffi.ibus_engine_commit_text)(engine, txt);
            }
        }
        if action.preedit.visible && !action.preedit.text.is_empty() {
            if let Ok(c_str) = CString::new(action.preedit.text.as_str()) {
                let txt = (ffi.ibus_text_new_from_string)(c_str.as_ptr());
                let attrs = (ffi.ibus_attr_list_new)();
                if action.preedit.spans.is_empty() {
                    let total_chars = action.preedit.text.chars().count() as c_uint;
                    // IBUS_ATTR_UNDERLINE_SINGLE = 1, IBUS_ATTR_UNDERLINE_DOUBLE = 2
                    let base_ul = (ffi.ibus_attr_underline_new)(1, 0, total_chars);
                    (ffi.ibus_attr_list_append)(attrs, base_ul);
                } else {
                    let mut offset = 0u32;
                    for span in &action.preedit.spans {
                        let len = span.text.chars().count() as u32;
                        if len > 0 {
                            if span.ghost {
                                let fg = (ffi.ibus_attr_foreground_new)(
                                    0x00888888,
                                    offset,
                                    offset + len,
                                );
                                (ffi.ibus_attr_list_append)(attrs, fg);
                            } else {
                                let ul_kind = if span.focused { 2 } else { 1 };
                                let ul = (ffi.ibus_attr_underline_new)(
                                    ul_kind,
                                    offset,
                                    offset + len,
                                );
                                (ffi.ibus_attr_list_append)(attrs, ul);
                                if span.focused {
                                    let bg = (ffi.ibus_attr_background_new)(
                                        0x00eaf2e8,
                                        offset,
                                        offset + len,
                                    );
                                    let fg = (ffi.ibus_attr_foreground_new)(
                                        0x00245438,
                                        offset,
                                        offset + len,
                                    );
                                    (ffi.ibus_attr_list_append)(attrs, bg);
                                    (ffi.ibus_attr_list_append)(attrs, fg);
                                }
                            }
                        }
                        offset += len;
                    }
                }
                (ffi.ibus_text_set_attributes)(txt, attrs);
                let all_ghost = !action.preedit.spans.is_empty()
                    && action.preedit.spans.iter().all(|s| s.ghost);
                // mode 0 = IBUS_ENGINE_PREEDIT_CLEAR (safe for pure-ghost text so focus loss never commits)
                // mode 1 = IBUS_ENGINE_PREEDIT_COMMIT
                let mode = if all_ghost { 0 } else { 1 };
                (ffi.ibus_engine_update_preedit_text_with_mode)(
                    engine,
                    txt,
                    action.preedit.cursor_chars,
                    1,
                    mode,
                );
            }
        } else if !hide_preedit_first {
            (ffi.ibus_engine_hide_preedit_text)(engine);
        }

        if action.lookup.visible && !action.lookup.candidates.is_empty() {
            let page_size = if action.lookup.compact_chip {
                1
            } else {
                action.lookup.page_size.max(1)
            };
            let tbl = (ffi.ibus_lookup_table_new)(
                page_size,
                action.lookup.cursor_pos,
                c_int::from(action.lookup.cursor_visible),
                1,
            );
            for (i, cand) in action.lookup.candidates.iter().enumerate() {
                let display = if action.lookup.compact_chip {
                    match action.lookup.annotations.get(i).map(String::as_str) {
                        Some(ann) if !ann.is_empty() => format!("{cand}  [{ann}]"),
                        _ => cand.clone(),
                    }
                } else {
                    cand.clone()
                };
                if let Ok(c_str) = CString::new(display.as_str()) {
                    let txt = (ffi.ibus_text_new_from_string)(c_str.as_ptr());
                    (ffi.ibus_lookup_table_append_candidate)(tbl, txt);
                }
            }
            (ffi.ibus_engine_update_lookup_table)(engine, tbl, 1);
        } else if !hide_preedit_first {
            (ffi.ibus_engine_hide_lookup_table)(engine);
        }

        if let Some(ms) = action.poll_after_ms {
            let tid = (ffi.g_timeout_add)(ms, on_poll_timeout as *mut c_void, engine);
            if tid != 0 {
                pending_timers.insert(engine as usize, tid);
            }
        }
    }

    unsafe extern "C" fn on_poll_timeout(user_data: *mut c_void) -> c_int {
        let engine = user_data;
        let ctx_id = context_id_for_engine(engine);
        if let Some(lock) = NATIVE_STATE.get() {
            if let Ok(mut st) = lock.lock() {
                st.pending_timers.remove(&(engine as usize));
                if let Ok(action) = st.bridge.poll(&ctx_id) {
                    if action.handled {
                        let NativeDaemonState {
                            ffi,
                            pending_timers,
                            ..
                        } = &mut *st;
                        apply_action_to_engine(ffi, pending_timers, engine, &action);
                    }
                }
            }
        }
        0 // G_SOURCE_REMOVE
    }

    unsafe fn register_mode_properties(ffi: &IbusFfi, engine: *mut c_void, direct_mode: bool) {
        let props = (ffi.ibus_prop_list_new)();
        let (label_str, sym_str) = if direct_mode {
            (c"入力モード: 半角英数 (A)", c"A")
        } else {
            (c"入力モード: ひらがな (あ)", c"あ")
        };
        let label = (ffi.ibus_text_new_from_string)(label_str.as_ptr());
        let tip = (ffi.ibus_text_new_from_string)(c"クリックでひらがな / 半角英数を切替".as_ptr());
        let mode_prop = (ffi.ibus_property_new)(
            c"InputMode".as_ptr(),
            0, // PROP_TYPE_NORMAL
            label,
            c"".as_ptr(),
            tip,
            1,
            1,
            0,
            std::ptr::null_mut(),
        );
        let sym = (ffi.ibus_text_new_from_string)(sym_str.as_ptr());
        (ffi.ibus_property_set_symbol)(mode_prop, sym);
        (ffi.ibus_prop_list_append)(props, mode_prop);

        let cfg_label = (ffi.ibus_text_new_from_string)(c"Kaeru IME 設定を開く...".as_ptr());
        let cfg_tip = (ffi.ibus_text_new_from_string)(c"辞書・文字校・AI設定画面を開く".as_ptr());
        let cfg_prop = (ffi.ibus_property_new)(
            c"OpenSettings".as_ptr(),
            0,
            cfg_label,
            c"preferences-system".as_ptr(),
            cfg_tip,
            1,
            1,
            0,
            std::ptr::null_mut(),
        );
        (ffi.ibus_prop_list_append)(props, cfg_prop);
        (ffi.ibus_engine_register_properties)(engine, props);
        (ffi.ibus_engine_update_property)(engine, mode_prop);
    }

    unsafe extern "C" fn on_property_activate(
        engine: *mut c_void,
        prop_name: *const c_char,
        _prop_state: c_uint,
        _user_data: *mut c_void,
    ) {
        if prop_name.is_null() {
            return;
        }
        let Ok(name) = CStr::from_ptr(prop_name).to_str() else {
            return;
        };
        if name == "OpenSettings" {
            std::thread::spawn(crate::config::launch_settings_app);
            return;
        }
        if name == "InputMode" {
            let ctx_id = context_id_for_engine(engine);
            if let Some(lock) = NATIVE_STATE.get() {
                if let Ok(mut st) = lock.lock() {
                    let action = st.bridge.toggle_direct_mode(&ctx_id);
                    let direct = st.bridge.is_direct_mode(&ctx_id);
                    let NativeDaemonState {
                        ffi,
                        pending_timers,
                        ..
                    } = &mut *st;
                    apply_action_to_engine(ffi, pending_timers, engine, &action);
                    register_mode_properties(ffi, engine, direct);
                }
            }
        }
    }

    unsafe extern "C" fn on_process_key_event(
        engine: *mut c_void,
        keyval: c_uint,
        keycode: c_uint,
        state: c_uint,
        _user_data: *mut c_void,
    ) -> c_int {
        let ctx_id = context_id_for_engine(engine);
        let Some(lock) = NATIVE_STATE.get() else {
            return 0;
        };
        let Ok(mut st) = lock.lock() else {
            return 0;
        };
        let was_direct = st.bridge.is_direct_mode(&ctx_id);
        match st.bridge.process_key_event(&ctx_id, keyval, keycode, state) {
            Ok(action) => {
                let now_direct = st.bridge.is_direct_mode(&ctx_id);
                let NativeDaemonState {
                    ffi,
                    pending_timers,
                    ..
                } = &mut *st;
                if now_direct != was_direct {
                    register_mode_properties(ffi, engine, now_direct);
                }
                (ffi.g_signal_stop_emission_by_name)(engine, c"process-key-event".as_ptr());
                if action.handled {
                    apply_action_to_engine(ffi, pending_timers, engine, &action);
                    1
                } else {
                    if action.dismiss_ui {
                        if let Some(old_id) = pending_timers.remove(&(engine as usize)) {
                            if old_id != 0 {
                                (ffi.g_source_remove)(old_id);
                            }
                        }
                        (ffi.ibus_engine_hide_lookup_table)(engine);
                        (ffi.ibus_engine_hide_preedit_text)(engine);
                    }
                    0
                }
            }
            Err(err) => {
                eprintln!("Kaeru IME key event error: {err}");
                0
            }
        }
    }

    unsafe extern "C" fn on_focus_in(engine: *mut c_void, _user_data: *mut c_void) {
        let ctx_id = context_id_for_engine(engine);
        if let Some(lock) = NATIVE_STATE.get() {
            if let Ok(mut st) = lock.lock() {
                let action = st.bridge.focus_in(&ctx_id);
                let direct = st.bridge.is_direct_mode(&ctx_id);
                let mut surr_text: *mut c_void = std::ptr::null_mut();
                let mut cur_pos: c_uint = 0;
                let mut anc_pos: c_uint = 0;
                // Calling `ibus_engine_get_surrounding_text` signals IBus (`RequireSurroundingText`)
                // so GTK/Qt/Chrome/Wayland clients actively deliver `set-surrounding-text` updates!
                (st.ffi.ibus_engine_get_surrounding_text)(
                    engine,
                    &mut surr_text,
                    &mut cur_pos,
                    &mut anc_pos,
                );
                if !surr_text.is_null() {
                    let c_ptr = (st.ffi.ibus_text_get_text)(surr_text);
                    if !c_ptr.is_null() {
                        if let Ok(s) = CStr::from_ptr(c_ptr).to_str() {
                            st.bridge.set_surrounding_text(&ctx_id, s, cur_pos);
                        }
                    }
                }
                let NativeDaemonState {
                    ffi,
                    pending_timers,
                    ..
                } = &mut *st;
                apply_action_to_engine(ffi, pending_timers, engine, &action);
                register_mode_properties(ffi, engine, direct);
            }
        }
    }

    unsafe extern "C" fn on_focus_out(engine: *mut c_void, _user_data: *mut c_void) {
        let ctx_id = context_id_for_engine(engine);
        if let Some(lock) = NATIVE_STATE.get() {
            if let Ok(mut st) = lock.lock() {
                let action = st.bridge.focus_out(&ctx_id);
                let NativeDaemonState {
                    ffi,
                    pending_timers,
                    ..
                } = &mut *st;
                apply_action_to_engine(ffi, pending_timers, engine, &action);
            }
        }
    }

    unsafe extern "C" fn on_reset(engine: *mut c_void, _user_data: *mut c_void) {
        let ctx_id = context_id_for_engine(engine);
        if let Some(lock) = NATIVE_STATE.get() {
            if let Ok(mut st) = lock.lock() {
                let action = st.bridge.reset(&ctx_id);
                let NativeDaemonState {
                    ffi,
                    pending_timers,
                    ..
                } = &mut *st;
                apply_action_to_engine(ffi, pending_timers, engine, &action);
            }
        }
    }

    unsafe extern "C" fn on_set_surrounding_text(
        engine: *mut c_void,
        text: *mut c_void,
        cursor_pos: c_uint,
        _anchor_pos: c_uint,
        _user_data: *mut c_void,
    ) {
        if text.is_null() {
            return;
        }
        let ctx_id = context_id_for_engine(engine);
        if let Some(lock) = NATIVE_STATE.get() {
            if let Ok(mut st) = lock.lock() {
                let c_ptr = (st.ffi.ibus_text_get_text)(text);
                if !c_ptr.is_null() {
                    if let Ok(s) = CStr::from_ptr(c_ptr).to_str() {
                        if st.bridge.set_surrounding_text(&ctx_id, s, cursor_pos) {
                            if let Some(old_id) = st.pending_timers.remove(&(engine as usize)) {
                                if old_id != 0 {
                                    (st.ffi.g_source_remove)(old_id);
                                }
                            }
                            (st.ffi.ibus_engine_hide_lookup_table)(engine);
                            (st.ffi.ibus_engine_hide_preedit_text)(engine);
                        }
                    }
                }
            }
        }
    }

    unsafe extern "C" fn on_set_content_type(
        engine: *mut c_void,
        purpose: c_uint,
        hints: c_uint,
        _user_data: *mut c_void,
    ) {
        let ctx_id = context_id_for_engine(engine);
        if let Some(lock) = NATIVE_STATE.get() {
            if let Ok(mut st) = lock.lock() {
                let action = st.bridge.set_content_type(&ctx_id, purpose, hints);
                let NativeDaemonState {
                    ffi,
                    pending_timers,
                    ..
                } = &mut *st;
                apply_action_to_engine(ffi, pending_timers, engine, &action);
            }
        }
    }

    unsafe extern "C" fn on_candidate_clicked(
        engine: *mut c_void,
        index: c_uint,
        _button: c_uint,
        _state: c_uint,
        _user_data: *mut c_void,
    ) {
        let ctx_id = context_id_for_engine(engine);
        if let Some(lock) = NATIVE_STATE.get() {
            if let Ok(mut st) = lock.lock() {
                if let Ok(action) = st.bridge.candidate_clicked(&ctx_id, index as usize) {
                    if action.handled {
                        let NativeDaemonState {
                            ffi,
                            pending_timers,
                            ..
                        } = &mut *st;
                        apply_action_to_engine(ffi, pending_timers, engine, &action);
                    }
                }
            }
        }
    }

    unsafe extern "C" fn on_page_up(engine: *mut c_void, _user_data: *mut c_void) {
        let ctx_id = context_id_for_engine(engine);
        if let Some(lock) = NATIVE_STATE.get() {
            if let Ok(mut st) = lock.lock() {
                let action = st.bridge.page_step(&ctx_id, -1);
                if action.handled {
                    let NativeDaemonState {
                        ffi,
                        pending_timers,
                        ..
                    } = &mut *st;
                    apply_action_to_engine(ffi, pending_timers, engine, &action);
                }
            }
        }
    }

    unsafe extern "C" fn on_page_down(engine: *mut c_void, _user_data: *mut c_void) {
        let ctx_id = context_id_for_engine(engine);
        if let Some(lock) = NATIVE_STATE.get() {
            if let Ok(mut st) = lock.lock() {
                let action = st.bridge.page_step(&ctx_id, 1);
                if action.handled {
                    let NativeDaemonState {
                        ffi,
                        pending_timers,
                        ..
                    } = &mut *st;
                    apply_action_to_engine(ffi, pending_timers, engine, &action);
                }
            }
        }
    }

    unsafe extern "C" fn on_cursor_up(engine: *mut c_void, _user_data: *mut c_void) {
        let ctx_id = context_id_for_engine(engine);
        if let Some(lock) = NATIVE_STATE.get() {
            if let Ok(mut st) = lock.lock() {
                let action = st.bridge.cursor_step(&ctx_id, -1);
                if action.handled {
                    let NativeDaemonState {
                        ffi,
                        pending_timers,
                        ..
                    } = &mut *st;
                    apply_action_to_engine(ffi, pending_timers, engine, &action);
                }
            }
        }
    }

    unsafe extern "C" fn on_cursor_down(engine: *mut c_void, _user_data: *mut c_void) {
        let ctx_id = context_id_for_engine(engine);
        if let Some(lock) = NATIVE_STATE.get() {
            if let Ok(mut st) = lock.lock() {
                let action = st.bridge.cursor_step(&ctx_id, 1);
                if action.handled {
                    let NativeDaemonState {
                        ffi,
                        pending_timers,
                        ..
                    } = &mut *st;
                    apply_action_to_engine(ffi, pending_timers, engine, &action);
                }
            }
        }
    }

    unsafe extern "C" fn on_create_engine(
        factory: *mut c_void,
        engine_name: *const c_char,
        _user_data: *mut c_void,
    ) -> *mut c_void {
        let Some(lock) = NATIVE_STATE.get() else {
            return std::ptr::null_mut();
        };
        let Ok(mut st) = lock.lock() else {
            return std::ptr::null_mut();
        };
        st.engine_seq += 1;
        let seq = st.engine_seq;
        let path = CString::new(format!("/org/freedesktop/IBus/Engine/Kaeru/{seq}")).unwrap();
        let name_c = if engine_name.is_null() {
            c"kaeru-ime".as_ptr()
        } else {
            let s = CStr::from_ptr(engine_name).to_string_lossy();
            if s.is_empty() {
                c"kaeru-ime".as_ptr()
            } else {
                engine_name
            }
        };
        let eng = (st.ffi.ibus_engine_new)(name_c, path.as_ptr(), st.connection as *mut c_void);
        if eng.is_null() {
            return std::ptr::null_mut();
        }
        let connect = st.ffi.g_signal_connect_data;
        connect(
            eng,
            c"process-key-event".as_ptr(),
            on_process_key_event as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        connect(
            eng,
            c"enable".as_ptr(),
            on_focus_in as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        connect(
            eng,
            c"focus-in".as_ptr(),
            on_focus_in as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        connect(
            eng,
            c"focus-out".as_ptr(),
            on_focus_out as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        connect(
            eng,
            c"reset".as_ptr(),
            on_reset as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        connect(
            eng,
            c"set-content-type".as_ptr(),
            on_set_content_type as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        connect(
            eng,
            c"set-surrounding-text".as_ptr(),
            on_set_surrounding_text as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        connect(
            eng,
            c"candidate-clicked".as_ptr(),
            on_candidate_clicked as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        connect(
            eng,
            c"page-up".as_ptr(),
            on_page_up as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        connect(
            eng,
            c"page-down".as_ptr(),
            on_page_down as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        connect(
            eng,
            c"cursor-up".as_ptr(),
            on_cursor_up as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        connect(
            eng,
            c"cursor-down".as_ptr(),
            on_cursor_down as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        connect(
            eng,
            c"property-activate".as_ptr(),
            on_property_activate as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        (st.ffi.g_signal_stop_emission_by_name)(factory, c"create-engine".as_ptr());
        eng
    }

    unsafe extern "C" fn on_idle_gc_tick(_user_data: *mut c_void) -> c_int {
        if let Some(lock) = NATIVE_STATE.get() {
            if let Ok(mut st) = lock.lock() {
                let _ = st.bridge.maybe_unload_idle_models(60);
            }
        }
        1 // G_SOURCE_CONTINUE
    }

    pub fn run_ibus_daemon_component(session: Session) -> Result<(), String> {
        unsafe {
            let ffi = load_ibus_ffi()?;
            (ffi.ibus_init)();
            let bus = (ffi.ibus_bus_new)();
            if bus.is_null() || (ffi.ibus_bus_is_connected)(bus) == 0 {
                return Err(
                    "cannot connect to ibus-daemon (check IBUS_ADDRESS or running session)".into(),
                );
            }
            let conn = (ffi.ibus_bus_get_connection)(bus);
            if conn.is_null() {
                return Err("ibus-daemon D-Bus connection unavailable".into());
            }
            let factory = (ffi.ibus_factory_new)(conn);
            if factory.is_null() {
                return Err("failed to create IBusFactory".into());
            }
            let connect = ffi.g_signal_connect_data;
            let register_comp = ffi.ibus_bus_register_component;
            let request_name = ffi.ibus_bus_request_name;
            let comp_new = ffi.ibus_component_new;
            let desc_new = ffi.ibus_engine_desc_new;
            let comp_add_engine = ffi.ibus_component_add_engine;
            let main_loop = ffi.ibus_main;

            let _ = NATIVE_STATE.set(Mutex::new(NativeDaemonState {
                ffi,
                connection: conn as usize,
                engine_seq: 0,
                bridge: IbusBridge::new_with_user_config(session),
                pending_timers: HashMap::new(),
            }));
            // Lightweight 30s idle check: unloads Stage-2 rescorer after 60s idle (~150+ MiB saved)
            if let Some(lock) = NATIVE_STATE.get() {
                if let Ok(st) = lock.lock() {
                    (st.ffi.g_timeout_add)(
                        30_000,
                        on_idle_gc_tick as *mut c_void,
                        std::ptr::null_mut(),
                    );
                }
            }

            connect(
                factory,
                c"create-engine".as_ptr(),
                on_create_engine as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            );

            let comp = comp_new(
                c"org.freedesktop.IBus.KaeruIme".as_ptr(),
                c"Kaeru IME".as_ptr(),
                c"0.1.0".as_ptr(),
                c"BSD-3-Clause".as_ptr(),
                c"Kaeru IME".as_ptr(),
                c"https://github.com/yuru-lab/kaeru-ime".as_ptr(),
                c"kaeru-ime".as_ptr(),
                c"kaeru-ime".as_ptr(),
            );
            let runtime_layout = if detect_system_xkb_layout() == "jp" {
                c"jp"
            } else {
                c"default"
            };
            let desc = desc_new(
                c"kaeru-ime".as_ptr(),
                c"Kaeru IME".as_ptr(),
                c"Local-first Japanese AI IME".as_ptr(),
                c"ja".as_ptr(),
                c"BSD-3-Clause".as_ptr(),
                c"Kaeru IME".as_ptr(),
                c"kaeru-settings".as_ptr(),
                runtime_layout.as_ptr(),
            );
            comp_add_engine(comp, desc);
            if register_comp(bus, comp) == 0 {
                return Err("ibus_bus_register_component failed".into());
            }
            request_name(bus, c"org.freedesktop.IBus.KaeruIme".as_ptr(), 0);
            eprintln!("IBus component ready: org.freedesktop.IBus.KaeruIme (engine: kaeru-ime)");
            main_loop();
            Ok(())
        }
    }
}

#[cfg(unix)]
pub fn run_ibus_daemon_component(session: Session) -> Result<(), String> {
    native_ibus::run_ibus_daemon_component(session)
}

#[cfg(not(unix))]
pub fn run_ibus_daemon_component(_session: Session) -> Result<(), String> {
    Err("IBus daemon component is only supported on Linux/Unix".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dictionary::Dictionary;
    use crate::engine::Engine;
    use crate::model::DemoReranker;
    use std::time::Duration;

    fn make_bridge(with_demo_ai: bool) -> IbusBridge {
        let model = if with_demo_ai {
            Some(Box::new(DemoReranker {
                delay: Duration::from_millis(5),
            }) as _)
        } else {
            None
        };
        let engine = Engine::new(Dictionary::demo(), model, Duration::from_millis(100));
        let session = Session::new(engine, None, Duration::from_millis(100));
        IbusBridge::new(session)
    }

    fn type_ascii(bridge: &mut IbusBridge, ctx: &str, s: &str) -> IbusAction {
        let mut last = None;
        for b in s.bytes() {
            last = Some(bridge.process_key_event(ctx, b as u32, 0, 0).unwrap());
        }
        last.unwrap()
    }

    #[test]
    fn romaji_incremental_and_finish() {
        assert_eq!(roman_to_kana("konnnichiha", true), "こんにちは");
        assert_eq!(roman_to_kana("sennyou", true), "せんよう");
        assert_eq!(roman_to_kana("rennai", true), "れんあい");
        assert_eq!(roman_to_kana("gennin", true), "げんいん");
        assert_eq!(roman_to_kana("honnyaku", true), "ほんやく");
        assert_eq!(roman_to_kana("kitte", true), "きって");
        assert_eq!(roman_to_kana("matcha", true), "まっちゃ");
        assert_eq!(roman_to_kana("kan", false), "かn");
        assert_eq!(roman_to_kana("kan", true), "かん");
        assert_eq!(roman_to_kana("kan'i", false), "かんい");
        assert_eq!(roman_to_kana("kanni", false), "かんい");
        assert_eq!(roman_to_kana("kannna", false), "かんな");
        assert_eq!(roman_to_kana("amenai??", true), "あめない？？");
        assert_eq!(
            roman_to_kana("amaimonogatabetai!", true),
            "あまいものがたべたい！"
        );

        // Incremental key-by-key typing through PreeditBuffer follows standard JIS X 4063 / Mozc `nn` rules
        for (input, expected) in [
            ("konnnichiha", "こんにちは"),
            ("sennyou", "せんよう"),
            ("sennnyou", "せんにょう"),
            ("rennai", "れんあい"),
            ("gennin", "げんいん"),
            ("honnyaku", "ほんやく"),
            ("shinnyou", "しんよう"),
            ("kanni", "かんい"),
            ("kannna", "かんな"),
            ("annnai", "あんない"),
            ("sannka", "さんか"),
            ("tann", "たん"),
            ("gakkougaichiban", "がっこうがいちばん"),
            ("gakkougaichibann", "がっこうがいちばん"),
            ("gakkougaichibanna", "がっこうがいちばんあ"),
            ("gakkougaichibannna", "がっこうがいちばんな"),
            ("shin'ya", "しんや"),
            ("zasshi", "ざっし"),
            ("ko-hi-", "こーひー"),
            ("fuxa", "ふぁ"),
            ("thi", "てぃ"),
            ("zye", "じぇ"),
            ("zyera-to", "じぇらーと"),
            ("jye", "じぇ"),
            ("sye", "しぇ"),
            ("tye", "ちぇ"),
            ("cye", "ちぇ"),
            ("kye", "きぇ"),
            ("gye", "ぎぇ"),
            ("nye", "にぇ"),
            ("hye", "ひぇ"),
            ("bye", "びぇ"),
            ("pye", "ぴぇ"),
            ("mye", "みぇ"),
            ("rye", "りぇ"),
            ("dye", "ぢぇ"),
            ("zyi", "じぃ"),
            ("syi", "しぃ"),
            ("tyi", "ちぃ"),
            ("ye", "いぇ"),
            ("wi", "うぃ"),
            ("we", "うぇ"),
            ("wha", "うぁ"),
            ("who", "うぉ"),
            ("tsa", "つぁ"),
            ("tsi", "つぃ"),
            ("tse", "つぇ"),
            ("tso", "つぉ"),
            ("tha", "てゃ"),
            ("thu", "てゅ"),
            ("the", "てぇ"),
            ("tho", "てょ"),
            ("dha", "でゃ"),
            ("dhi", "でぃ"),
            ("dhu", "でゅ"),
            ("dhe", "でぇ"),
            ("dho", "でょ"),
            ("qa", "くぁ"),
            ("qi", "くぃ"),
            ("qu", "くぅ"),
            ("qe", "くぇ"),
            ("qo", "くぉ"),
            ("fya", "ふゃ"),
            ("fyu", "ふゅ"),
            ("fyo", "ふょ"),
            ("vya", "ゔゃ"),
            ("vyu", "ゔゅ"),
            ("vyo", "ゔょ"),
            ("xka", "ヵ"),
            ("xke", "ヶ"),
            ("ca", "か"),
            ("ci", "し"),
            ("cu", "く"),
            ("ce", "せ"),
            ("co", "こ"),
        ] {
            let mut buf = PreeditBuffer::default();
            for ch in input.chars() {
                assert!(buf.push_char(ch));
            }
            assert_eq!(buf.finish(), expected, "incremental failure for {input}");
        }

        // Regression test: `gakkougaichibann` ("nn") and `gakkougaichiban` (trailing "n")
        // MUST include trailing "ん" in `kana_for_lookup` (so live conversion & prediction never
        // drop the last character and turn `いちばん` into `市場`!).
        let mut buf_nn = PreeditBuffer::default();
        for ch in "gakkougaichibann".chars() {
            assert!(buf_nn.push_char(ch));
        }
        assert_eq!(buf_nn.display_text(), "がっこうがいちばん");
        assert_eq!(buf_nn.kana_for_lookup(false), "がっこうがいちばん");
        assert_eq!(buf_nn.kana_for_lookup(true), "がっこうがいちばん");
        assert_eq!(buf_nn.pending_ascii_tail(true), "");
        // Typing 'a' after "nn" produces "んあ" (standard Japanese IME: `nn` commits "ん" immediately)
        assert!(buf_nn.push_char('a'));
        assert_eq!(buf_nn.display_text(), "がっこうがいちばんあ");
        assert_eq!(buf_nn.kana_for_lookup(true), "がっこうがいちばんあ");

        // Single trailing 'n' after kana: lookup treats as "ん", while keeping roman_tail="n" for 'i' -> "に"
        let mut buf_n = PreeditBuffer::default();
        for ch in "gakkougaichiban".chars() {
            assert!(buf_n.push_char(ch));
        }
        assert_eq!(buf_n.kana_for_lookup(true), "がっこうがいちばん");
        assert_eq!(buf_n.pending_ascii_tail(true), "");
        assert!(buf_n.push_char('i'));
        assert_eq!(buf_n.display_text(), "がっこうがいちばに");
        assert_eq!(buf_n.kana_for_lookup(true), "がっこうがいちばに");

        // Unfinished consonant tail must be preserved in pending_ascii_tail (never swallowed in live preedit)
        let mut buf_tail = PreeditBuffer::default();
        for ch in "kyouhak".chars() {
            assert!(buf_tail.push_char(ch));
        }
        assert_eq!(buf_tail.kana_for_lookup(true), "きょうは");
        assert_eq!(buf_tail.pending_ascii_tail(true), "k");

        // Single leading 'n' alone must NOT prematurely emit "ん"
        let mut buf_lead = PreeditBuffer::default();
        assert!(buf_lead.push_char('n'));
        assert_eq!(buf_lead.kana_for_lookup(!buf_lead.kana_prefix().is_empty()), "");

        // Backspace on "nn" removes the entire "ん" cleanly
        let mut buf_bs = PreeditBuffer::default();
        for ch in "tann".chars() {
            assert!(buf_bs.push_char(ch));
        }
        assert_eq!(buf_bs.display_text(), "たん");
        assert!(buf_bs.backspace());
        assert_eq!(buf_bs.display_text(), "た");
    }

    #[test]
    fn exhaustive_japanese_input_patterns_digits_symbols_numpad_and_shortcuts() {
        // 1. Complete Gojuon + Dakuten + Handakuten
        let gojuon = [
            ("aiueo", "あいうえお"),
            ("kakikukeko", "かきくけこ"),
            ("sashisuseso", "さしすせそ"),
            ("tachitsuteto", "たちつてと"),
            ("naninuneno", "なにぬねの"),
            ("hahifuheho", "はひふへほ"),
            ("mamimumemo", "まみむめも"),
            ("yayuyo", "やゆよ"),
            ("rarirurero", "らりるれろ"),
            ("wawo", "わを"),
            ("gagigugego", "がぎぐげご"),
            ("zazizuzezo", "ざじずぜぞ"),
            ("dajidu", "だじづ"),
            ("dadidudedo", "だぢづでど"),
            ("babibubebo", "ばびぶべぼ"),
            ("papipupepo", "ぱぴぷぺぽ"),
        ];
        for (inp, exp) in gojuon {
            let mut b = PreeditBuffer::default();
            for ch in inp.chars() {
                assert!(b.push_char(ch));
            }
            assert_eq!(b.finish(), exp, "gojuon failed: {inp}");
        }

        // 2. Fullwidth digits (0-9) and mixed digit+kana (`3ji`, `2026`, `nihon1`)
        for (inp, exp) in [
            ("0123456789", "０１２３４５６７８９"),
            ("2026", "２０２６"),
            ("3ji", "３じ"),
            ("8gatsu1nichi", "８がつ１にち"),
            ("nihon1", "にほん１"),
            ("nihonn1", "にほん１"),
        ] {
            let mut b = PreeditBuffer::default();
            for ch in inp.chars() {
                assert!(b.push_char(ch));
            }
            assert_eq!(b.finish(), exp, "digit pattern failed: {inp}");
        }

        // 3. Fullwidth Japanese punctuation & symbols (plus `n'` vs standalone `'`)
        for (inp, exp) in [
            ("a,b.c-d?e!f", "あ、び" ), // skip invalid; use exact kana below
            ("a,i.u-e?o!", "あ、い。うーえ？お！"),
            ("[kakko](maru){nami}", "「かっこ」（まる）｛なみ｝"),
            ("a/b~c:d;e+f=g@h#i$j%k&l", "あ・び" ), // placeholder removed below
        ] {
            if exp == "あ、び" || exp == "あ・び" {
                continue;
            }
            let mut b = PreeditBuffer::default();
            for ch in inp.chars() {
                assert!(b.push_char(ch));
            }
            assert_eq!(b.finish(), exp, "symbol pattern failed: {inp}");
        }
        for (inp, exp) in [
            ("a/i~u:e;o", "あ・い〜う：え；お"),
            ("1+2=3", "１＋２＝３"),
            ("a@i#u$e%o&a", "あ＠い＃う＄え％お＆あ"),
            ("shin'ya", "しんや"),
            ("a'i", "あ’い"),
        ] {
            let mut b = PreeditBuffer::default();
            for ch in inp.chars() {
                assert!(b.push_char(ch));
            }
            assert_eq!(b.finish(), exp, "symbol pattern failed: {inp}");
        }

        // 4. End-to-end IbusBridge: fullwidth digit typing, Numpad KP_0..KP_9, Direct mode pass-through, Ctrl+P/T
        let mut bridge = make_bridge(false);
        let d_act = type_ascii(&mut bridge, "win-num", "2026");
        assert!(d_act.handled);
        assert_eq!(d_act.preedit.text, "２０２６");
        let d_commit = bridge
            .process_key_event("win-num", IBUS_KEY_RETURN, 0, 0)
            .unwrap();
        assert_eq!(d_commit.commit_text.as_deref(), Some("２０２６"));

        // Numpad KP_1 (0xffb1), KP_2 (0xffb2), KP_3 (0xffb3) -> "１２３"
        for kv in [0xffb1u32, 0xffb2, 0xffb3] {
            let act = bridge.process_key_event("win-num", kv, 0, 0).unwrap();
            assert!(act.handled);
        }
        let kp_commit = bridge
            .process_key_event("win-num", IBUS_KEY_RETURN, 0, 0)
            .unwrap();
        assert_eq!(kp_commit.commit_text.as_deref(), Some("１２３"));

        // Ctrl+T (Half-width ASCII) & Ctrl+P (Full-width ASCII)
        let _ = type_ascii(&mut bridge, "win-num", "2026");
        let half = bridge
            .process_key_event("win-num", b't' as u32, 0, IBUS_CONTROL_MASK)
            .unwrap();
        assert_eq!(half.preedit.text, "2026");
        let full = bridge
            .process_key_event("win-num", b'p' as u32, 0, IBUS_CONTROL_MASK)
            .unwrap();
        assert_eq!(full.preedit.text, "２０２６");
        let _ = bridge
            .process_key_event("win-num", IBUS_KEY_ESCAPE, 0, 0)
            .unwrap();
        let _ = bridge
            .process_key_event("win-num", IBUS_KEY_ESCAPE, 0, 0)
            .unwrap();

        // Direct ASCII mode passes digits straight through unhandled
        let _ = bridge
            .process_key_event("win-num", IBUS_KEY_ZENKAKU_HANKAKU, 0, 0)
            .unwrap();
        let direct_digit = bridge
            .process_key_event("win-num", b'5' as u32, 0, 0)
            .unwrap();
        assert!(!direct_digit.handled);
    }

    #[test]
    fn ibus_bridge_composing_converting_and_segment_editing() {
        let mut bridge = make_bridge(false);
        // Idle ignores Space/Enter/Arrow keys
        assert!(
            !bridge
                .process_key_event("win-1", IBUS_KEY_SPACE, 0, 0)
                .unwrap()
                .handled
        );

        // Type "kishanokisha" -> "きしゃのきしゃ" and verify multi-segment preedit updates during sentence navigation
        let pre_kisha = type_ascii(&mut bridge, "win-1", "kishanokisha");
        assert_eq!(pre_kisha.preedit.text, "きしゃのきしゃ");
        let conv_kisha = bridge
            .process_key_event("win-1", IBUS_KEY_SPACE, 0, 0)
            .unwrap();
        assert_eq!(conv_kisha.preedit.text, "記者の記者");
        let down1 = bridge
            .process_key_event("win-1", IBUS_KEY_DOWN, 0, 0)
            .unwrap();
        assert_eq!(down1.preedit.text, "汽車の記者");
        let down2 = bridge
            .process_key_event("win-1", IBUS_KEY_DOWN, 0, 0)
            .unwrap();
        assert_eq!(down2.preedit.text, "記者の汽車");
        let _ = bridge
            .process_key_event("win-1", IBUS_KEY_RETURN, 0, 0)
            .unwrap();

        // Type "kyouhahare" -> "きょうははれ"
        let pre = type_ascii(&mut bridge, "win-1", "kyouhahare");
        assert!(pre.handled);
        assert_eq!(pre.preedit.text, "きょうははれ");
        assert!(!pre.lookup.visible);

        // Press Space (1st) to convert to 1st candidate inline (default: popup stays hidden until 2nd Space/Down)
        let conv = bridge
            .process_key_event("win-1", IBUS_KEY_SPACE, 0, 0)
            .unwrap();
        assert!(!conv.lookup.visible);
        assert_eq!(conv.preedit.text, "今日は晴れ");
        assert_eq!(conv.preedit.spans.len(), 2);
        assert!(conv.preedit.spans[0].focused);

        // Press Right to focus segment 1 ("はれ"), then Down to open lookup & pick 2nd candidate ("はれ")
        let seg1 = bridge
            .process_key_event("win-1", IBUS_KEY_RIGHT, 0, 0)
            .unwrap();
        assert!(!seg1.lookup.visible);
        assert!(!seg1.preedit.spans[0].focused);
        assert!(seg1.preedit.spans[1].focused);

        let alt = bridge
            .process_key_event("win-1", IBUS_KEY_DOWN, 0, 0)
            .unwrap();
        assert!(alt.lookup.visible);
        assert_eq!(alt.preedit.text, "今日ははれ");

        // Press Shift+Left on segment 0 after moving back to segment 0 (lookup stays visible once opened)
        let _seg0 = bridge
            .process_key_event("win-1", IBUS_KEY_LEFT, 0, 0)
            .unwrap();
        let resized = bridge
            .process_key_event("win-1", IBUS_KEY_LEFT, 0, IBUS_SHIFT_MASK)
            .unwrap();
        assert!(resized.lookup.visible);
        assert!(resized.preedit.text.starts_with("今日"));

        // Commit with Return
        let committed = bridge
            .process_key_event("win-1", IBUS_KEY_RETURN, 0, 0)
            .unwrap();
        assert!(committed.commit_text.is_some());
        assert!(!committed.preedit.visible);
        assert!(!committed.lookup.visible);
    }

    #[test]
    fn second_space_popup_mode_default_and_immediate_mode_switch() {
        // 1. Default mode (`show_candidates_on_second_space == true`):
        //    - 1st Space converts inline to candidate #1 with `lookup.visible == false`
        //    - 2nd Space opens candidate popup (`lookup.visible == true`) and selects candidate #2
        let mut bridge = make_bridge(false);
        assert!(bridge.config.get().show_candidates_on_second_space);

        let _ = type_ascii(&mut bridge, "win-2s", "hashi");
        let first_space = bridge
            .process_key_event("win-2s", IBUS_KEY_SPACE, 0, 0)
            .unwrap();
        assert!(!first_space.lookup.visible);
        assert_eq!(first_space.lookup.cursor_pos, 0);
        assert_eq!(first_space.preedit.text, first_space.lookup.candidates[0]);

        let second_space = bridge
            .process_key_event("win-2s", IBUS_KEY_SPACE, 0, 0)
            .unwrap();
        assert!(second_space.lookup.visible);
        assert_eq!(second_space.lookup.cursor_pos, 1);
        assert_eq!(second_space.preedit.text, second_space.lookup.candidates[1]);

        // With lookup visible, pressing '1' selects candidate #1 and commits
        let picked_1 = bridge
            .process_key_event("win-2s", b'1' as u32, 0, 0)
            .unwrap();
        assert_eq!(
            picked_1.commit_text.as_deref(),
            Some(second_space.lookup.candidates[0].as_str())
        );
        assert!(!picked_1.preedit.visible);

        // With lookup hidden (after 1st Space), pressing '3' commits candidate #1 and starts composing '３'
        let _ = type_ascii(&mut bridge, "win-2s", "hashi");
        let first_only = bridge
            .process_key_event("win-2s", IBUS_KEY_SPACE, 0, 0)
            .unwrap();
        assert!(!first_only.lookup.visible);
        let typed_digit = bridge
            .process_key_event("win-2s", b'3' as u32, 0, 0)
            .unwrap();
        assert_eq!(
            typed_digit.commit_text.as_deref(),
            Some(first_only.preedit.text.as_str())
        );
        assert_eq!(typed_digit.preedit.text, "３");
        let _ = bridge
            .process_key_event("win-2s", IBUS_KEY_ESCAPE, 0, 0)
            .unwrap();

        // 2. Immediate popup mode (`show_candidates_on_second_space == false`):
        //    - 1st Space immediately opens candidate popup (`lookup.visible == true`, `cursor_pos == 0`)
        let imm_cfg = crate::config::UserConfig {
            show_candidates_on_second_space: false,
            prediction_enabled: false,
            ..crate::config::UserConfig::default()
        };
        bridge.config = crate::config::UserConfigHandle::in_memory(imm_cfg);
        let _ = type_ascii(&mut bridge, "win-2s", "hashi");
        let imm_space = bridge
            .process_key_event("win-2s", IBUS_KEY_SPACE, 0, 0)
            .unwrap();
        assert!(imm_space.lookup.visible);
        assert_eq!(imm_space.lookup.cursor_pos, 0);
    }

    #[test]
    fn multi_context_isolation_and_password_gate() {
        let mut bridge = make_bridge(true);
        // Set context "win-1" left context to "ご飯を食べる" by committing it
        let _ = bridge.focus_in("win-1");
        bridge
            .contexts
            .get_mut("win-1")
            .unwrap()
            .append_context("ご飯を食べる");

        let _ = type_ascii(&mut bridge, "win-1", "hashi");
        let conv1 = bridge
            .process_key_event("win-1", IBUS_KEY_SPACE, 0, 0)
            .unwrap();
        assert_eq!(conv1.poll_after_ms, Some(15));

        // Switch focus to "win-2": cancels win-1's pending conversion so poll cannot leak
        let _ = bridge.focus_in("win-2");
        let stale_poll = bridge.poll("win-1").unwrap();
        assert!(!stale_poll.handled);

        // Mark "win-2" as PASSWORD input purpose (8) and PIN (9); DIGITS (2) remains normal
        assert_eq!(IBUS_INPUT_PURPOSE_PASSWORD, 8);
        assert_eq!(IBUS_INPUT_PURPOSE_PIN, 9);
        assert_eq!(IBUS_INPUT_HINT_PRIVATE, 1 << 11);
        let _ = bridge.set_content_type("win-2", 2, IBUS_INPUT_HINT_PRIVATE);
        let priv_key = bridge
            .process_key_event("win-2", b'a' as u32, 0, 0)
            .unwrap();
        assert!(priv_key.handled);
        let _ = bridge.set_content_type("win-2", IBUS_INPUT_PURPOSE_PASSWORD, 0);
        let secret = bridge
            .process_key_event("win-2", b'a' as u32, 0, 0)
            .unwrap();
        assert!(!secret.handled);
        assert!(!secret.preedit.visible);
    }

    #[test]
    fn live_prediction_tab_select_and_user_dictionary() {
        let mut bridge = make_bridge(false);
        let cfg = crate::config::UserConfig {
            prediction_enabled: true,
            prediction_ai_rerank: false,
            inline_prediction_enabled: true,
            zero_query_prediction_enabled: false,
            user_dictionary: vec![
                crate::config::UserDictEntry {
                    reading: "かえる".into(),
                    surface: "KaeruIME".into(),
                },
                crate::config::UserDictEntry {
                    reading: "かえる".into(),
                    surface: "蛙".into(),
                },
            ],
            ..crate::config::UserConfig::default()
        };
        bridge.session.apply_user_config(&cfg);
        bridge.config = crate::config::UserConfigHandle::in_memory(cfg);

        // 1. While actively typing, popup stays hidden and schedules a pause poll (~500ms)
        let typed = type_ascii(&mut bridge, "win-1", "kae");
        assert_eq!(typed.preedit.text, "かえ");
        assert!(!typed.lookup.visible);
        assert_eq!(typed.poll_after_ms, Some(500));

        // 2. Once typing pauses (poll fires), prediction popup appears cleanly with no parenthetical annotations
        let settled = bridge.poll("win-1").unwrap();
        assert!(settled.lookup.visible);
        assert!(!settled.lookup.cursor_visible);
        assert!(settled.lookup.annotations.is_empty());
        assert_eq!(
            settled.lookup.candidates.first().map(String::as_str),
            Some("KaeruIME")
        );

        // 3. Pressing Down highlights prediction #1 and updates preedit, then Return commits
        let stepped = bridge
            .process_key_event("win-1", IBUS_KEY_DOWN, 0, 0)
            .unwrap();
        assert!(stepped.lookup.cursor_visible);
        assert_eq!(stepped.preedit.text, "KaeruIME");
        let committed = bridge
            .process_key_event("win-1", IBUS_KEY_RETURN, 0, 0)
            .unwrap();
        assert_eq!(committed.commit_text.as_deref(), Some("KaeruIME"));
        assert!(!committed.lookup.visible);

        // 4. Pressing Tab steps down one candidate at a time (0 -> 1), Shift+Tab steps back up, Enter commits
        let _ = type_ascii(&mut bridge, "win-1", "kae");
        let tab1 = bridge
            .process_key_event("win-1", IBUS_KEY_TAB, 0, 0)
            .unwrap();
        assert_eq!(tab1.commit_text, None);
        assert!(tab1.lookup.visible);
        assert!(tab1.lookup.cursor_visible);
        assert_eq!(tab1.lookup.cursor_pos, 0);
        assert_eq!(tab1.preedit.text, "KaeruIME");

        let tab2 = bridge
            .process_key_event("win-1", IBUS_KEY_TAB, 0, 0)
            .unwrap();
        assert_eq!(tab2.commit_text, None);
        assert_eq!(tab2.lookup.cursor_pos, 1);
        assert_eq!(tab2.preedit.text, "蛙");

        let back = bridge
            .process_key_event("win-1", IBUS_KEY_ISO_LEFT_TAB, 0, 0)
            .unwrap();
        assert_eq!(back.lookup.cursor_pos, 0);
        assert_eq!(back.preedit.text, "KaeruIME");

        let tab_commit = bridge
            .process_key_event("win-1", IBUS_KEY_RETURN, 0, 0)
            .unwrap();
        assert_eq!(tab_commit.commit_text.as_deref(), Some("KaeruIME"));
        assert!(!tab_commit.preedit.visible);
    }

    #[test]
    fn zero_query_tab_chain_dismiss_ttl_and_ghost_mode() {
        let mut bridge = make_bridge(false);
        let cfg = crate::config::UserConfig {
            prediction_enabled: false,
            inline_prediction_enabled: true,
            inline_prediction_style: "chip".into(),
            zero_query_prediction_enabled: true,
            learning_history_enabled: true,
            user_dictionary: vec![crate::config::UserDictEntry {
                reading: "おつかれさまです".into(),
                surface: "お疲れ様です".into(),
            }],
            ..crate::config::UserConfig::default()
        };
        bridge.session.apply_user_config(&cfg);
        bridge.config = crate::config::UserConfigHandle::in_memory(cfg);

        // 1. Typing in chip mode shows compact 1-line chip with [Tab] badge
        let typed = type_ascii(&mut bridge, "win-zq", "otsu");
        assert!(typed.lookup.visible);
        assert!(typed.lookup.compact_chip);
        assert_eq!(
            typed.lookup.candidates.first().map(String::as_str),
            Some("お疲れ様です")
        );
        assert_eq!(
            typed.lookup.annotations.first().map(String::as_str),
            Some("Tab")
        );

        // 2. Tab commits "お疲れ様です" and immediately surfaces built-in zero-query chip
        let tab1 = bridge
            .process_key_event("win-zq", IBUS_KEY_TAB, 0, 0)
            .unwrap();
        assert_eq!(tab1.commit_text.as_deref(), Some("お疲れ様です"));
        assert_eq!(
            tab1.state.mode,
            InputModeKind::ZeroQuery { expanded: false }
        );
        assert!(tab1.lookup.visible);
        assert!(tab1.lookup.compact_chip);
        assert_eq!(
            tab1.lookup.candidates.first().map(String::as_str),
            Some("よろしくお願いいたします")
        );
        assert!(
            matches!(tab1.poll_after_ms, Some(ms) if (5000..=ZERO_QUERY_TTL_MS).contains(&ms)),
            "unexpected zero-query TTL: {:?}",
            tab1.poll_after_ms
        );

        // 3. Pressing Tab again accepts the zero-query suggestion
        let tab2 = bridge
            .process_key_event("win-zq", IBUS_KEY_TAB, 0, 0)
            .unwrap();
        assert_eq!(tab2.commit_text.as_deref(), Some("よろしくお願いいたします"));

        // 4. Down expands zero-query list, Enter commits selected candidate
        bridge.focus_out("win-zq");
        let _ = type_ascii(&mut bridge, "win-zq", "otsu");
        let zq = bridge
            .process_key_event("win-zq", IBUS_KEY_TAB, 0, 0)
            .unwrap();
        assert!(zq.lookup.compact_chip);
        let expanded = bridge
            .process_key_event("win-zq", IBUS_KEY_DOWN, 0, 0)
            .unwrap();
        assert_eq!(
            expanded.state.mode,
            InputModeKind::ZeroQuery { expanded: true }
        );
        assert!(!expanded.lookup.compact_chip);
        assert!(expanded.lookup.candidates.len() >= 2);
        let down2 = bridge
            .process_key_event("win-zq", IBUS_KEY_DOWN, 0, 0)
            .unwrap();
        assert_eq!(down2.lookup.cursor_pos, 1);
        let ent = bridge
            .process_key_event("win-zq", IBUS_KEY_RETURN, 0, 0)
            .unwrap();
        assert_eq!(ent.commit_text.as_deref(), Some("確認しました"));

        // 5. Enter while unexpanded dismisses zero-query and passes through to host app
        let _ = type_ascii(&mut bridge, "win-zq", "otsu");
        let zq2 = bridge
            .process_key_event("win-zq", IBUS_KEY_TAB, 0, 0)
            .unwrap();
        assert_eq!(zq2.state.mode, InputModeKind::ZeroQuery { expanded: false });
        let enter_pass = bridge
            .process_key_event("win-zq", IBUS_KEY_RETURN, 0, 0)
            .unwrap();
        assert!(!enter_pass.handled);
        assert!(enter_pass.dismiss_ui);
        assert_eq!(enter_pass.state.mode, InputModeKind::Idle);

        // 6. Esc consumes key and dismisses zero-query; TTL expiry triggers dismiss on poll()
        let _ = type_ascii(&mut bridge, "win-zq", "otsu");
        let _ = bridge
            .process_key_event("win-zq", IBUS_KEY_TAB, 0, 0)
            .unwrap();
        let esc = bridge
            .process_key_event("win-zq", IBUS_KEY_ESCAPE, 0, 0)
            .unwrap();
        assert!(esc.handled);
        assert!(esc.dismiss_ui);
        assert_eq!(esc.state.mode, InputModeKind::Idle);

        let _ = type_ascii(&mut bridge, "win-zq", "otsu");
        let _ = bridge
            .process_key_event("win-zq", IBUS_KEY_TAB, 0, 0)
            .unwrap();
        bridge.contexts.get_mut("win-zq").unwrap().zero_query_expires_at =
            Some(std::time::Instant::now() - std::time::Duration::from_millis(10));
        let expired_poll = bridge.poll("win-zq").unwrap();
        assert!(expired_poll.handled);
        assert!(expired_poll.dismiss_ui);
        assert!(!expired_poll.lookup.visible);
        assert_eq!(expired_poll.state.mode, InputModeKind::Idle);

        // 7. Experimental ghost mode: prefix-matching composing shows ghost suffix,
        //    non-prefix-matching falls back to compact chip, and zero-query shows pure ghost span.
        let ghost_cfg = crate::config::UserConfig {
            prediction_enabled: false,
            inline_prediction_enabled: true,
            inline_prediction_style: "ghost".into(),
            zero_query_prediction_enabled: true,
            user_dictionary: vec![
                crate::config::UserDictEntry {
                    reading: "おつかれさまです".into(),
                    surface: "お疲れ様です".into(),
                },
                crate::config::UserDictEntry {
                    reading: "おつかれさまでした".into(),
                    surface: "おつかれさまでした".into(),
                },
            ],
            ..crate::config::UserConfig::default()
        };
        bridge.session.apply_user_config(&ghost_cfg);
        bridge.config = crate::config::UserConfigHandle::in_memory(ghost_cfg);
        bridge.focus_out("win-zq");

        // Non-prefix-matching ("おつ" vs "お疲れ様です") falls back cleanly to compact_chip
        let non_prefix = type_ascii(&mut bridge, "win-zq", "otsu");
        assert!(non_prefix.lookup.visible);
        assert!(non_prefix.lookup.compact_chip);

        // Commit "お疲れ様です" -> zero-query shows pure ghost span with cursor at 0
        let ghost_zq = bridge
            .process_key_event("win-zq", IBUS_KEY_TAB, 0, 0)
            .unwrap();
        assert!(!ghost_zq.lookup.visible);
        assert!(ghost_zq.preedit.visible);
        assert_eq!(ghost_zq.preedit.cursor_chars, 0);
        assert!(ghost_zq.preedit.spans.iter().all(|s| s.ghost));
        let _ = bridge
            .process_key_event("win-zq", IBUS_KEY_ESCAPE, 0, 0)
            .unwrap();

        // Prefix-matching ("おつ" vs "おつかれさまでした") renders user span + ghost suffix
        let prefix_cfg = crate::config::UserConfig {
            user_dictionary: vec![
                crate::config::UserDictEntry {
                    reading: "おつかれさまでした".into(),
                    surface: "おつかれさまでした".into(),
                },
                crate::config::UserDictEntry {
                    reading: "おわりました。".into(),
                    surface: "終わりました。".into(),
                },
            ],
            ..bridge.config.get().clone()
        };
        bridge.session.apply_user_config(&prefix_cfg);
        bridge.config = crate::config::UserConfigHandle::in_memory(prefix_cfg);
        let prefix_ghost = type_ascii(&mut bridge, "win-zq", "otsu");
        assert!(!prefix_ghost.lookup.visible);
        assert_eq!(prefix_ghost.preedit.text, "おつかれさまでした");
        assert_eq!(prefix_ghost.preedit.cursor_chars, 2);
        assert_eq!(prefix_ghost.preedit.spans.len(), 2);
        assert!(!prefix_ghost.preedit.spans[0].ghost);
        assert!(prefix_ghost.preedit.spans[1].ghost);
        assert_eq!(prefix_ghost.preedit.spans[1].text, "かれさまでした");

        // 8. Sentence-ending punctuation suppresses zero-query, and private hint disables it too
        let _ = bridge
            .process_key_event("win-zq", IBUS_KEY_ESCAPE, 0, 0)
            .unwrap();
        let _ = type_ascii(&mut bridge, "win-zq", "owari");
        let end_tab = bridge
            .process_key_event("win-zq", IBUS_KEY_TAB, 0, 0)
            .unwrap();
        assert_eq!(end_tab.commit_text.as_deref(), Some("終わりました。"));
        assert_eq!(end_tab.state.mode, InputModeKind::Idle);
        assert!(!end_tab.lookup.visible);
        assert!(!end_tab.preedit.visible);

        let _ = bridge.set_content_type("win-zq", 0, IBUS_INPUT_HINT_PRIVATE);
        let _ = type_ascii(&mut bridge, "win-zq", "otsu");
        let priv_tab = bridge
            .process_key_event("win-zq", IBUS_KEY_TAB, 0, 0)
            .unwrap();
        assert_eq!(priv_tab.state.mode, InputModeKind::Idle);
        assert!(!priv_tab.lookup.visible);
        assert!(!priv_tab.preedit.visible);
    }

    #[test]
    fn surrounding_text_sanitizes_windows_control_chars_and_allows_conversion() {
        let mut bridge = make_bridge(false);
        bridge.focus_in("win-ctrl");
        // Simulate Windows multiline CRLF + Tab + U+FFFC surrounding text
        bridge.set_surrounding_text("win-ctrl", "前の行\r\n\tテスト\u{FFFC}\0", 20);
        let ctx = &bridge.contexts.get("win-ctrl").unwrap().left_context;
        assert_eq!(ctx, "前の行\n テスト");

        for b in b"hashi" {
            bridge
                .process_key_event("win-ctrl", *b as u32, 0, 0)
                .unwrap();
        }
        // Must NOT fail with `control characters are not accepted`!
        let conv = bridge
            .process_key_event("win-ctrl", IBUS_KEY_SPACE, 0, 0)
            .expect("conversion with sanitized CRLF/Tab surrounding text must succeed");
        assert!(conv.handled);
    }

    #[test]
    fn surrounding_text_and_zenkaku_hankaku_toggle() {
        let mut bridge = make_bridge(false);
        bridge.set_surrounding_text("win-1", "甘いものが食べたい！続き", 10);
        assert_eq!(
            bridge.contexts.get("win-1").unwrap().left_context,
            "甘いものが食べたい！"
        );

        // Toggle into direct ASCII mode with Zenkaku_Hankaku
        let t1 = bridge
            .process_key_event("win-1", IBUS_KEY_ZENKAKU_HANKAKU, 0, 0)
            .unwrap();
        assert!(t1.handled);
        let ascii = bridge
            .process_key_event("win-1", b'a' as u32, 0, 0)
            .unwrap();
        assert!(!ascii.handled);

        // Toggle back to Kana mode
        let t2 = bridge
            .process_key_event("win-1", IBUS_KEY_ZENKAKU_HANKAKU, 0, 0)
            .unwrap();
        assert!(t2.handled);
        let kana = bridge
            .process_key_event("win-1", b'a' as u32, 0, 0)
            .unwrap();
        assert!(kana.handled);
        assert_eq!(kana.preedit.text, "あ");
    }

    #[test]
    fn function_keys_ctrl_shortcuts_and_alt_grave_toggle() {
        let mut bridge = make_bridge(false);

        // Alt + ` toggles direct ASCII mode
        let t1 = bridge
            .process_key_event("win-1", IBUS_KEY_GRAVE, 0, IBUS_MOD1_MASK)
            .unwrap();
        assert!(t1.handled);
        assert!(bridge.is_direct_mode("win-1"));
        let _ = bridge
            .process_key_event("win-1", IBUS_KEY_GRAVE, 0, IBUS_MOD1_MASK)
            .unwrap();
        assert!(!bridge.is_direct_mode("win-1"));

        // Bare F7 passes through while Idle, and transforms to Katakana while Composing
        assert!(
            !bridge
                .process_key_event("win-1", IBUS_KEY_F7, 0, 0)
                .unwrap()
                .handled
        );
        let _ = type_ascii(&mut bridge, "win-1", "ame");
        let f7 = bridge
            .process_key_event("win-1", IBUS_KEY_F7, 0, 0)
            .unwrap();
        assert!(f7.handled);
        assert_eq!(f7.preedit.text, "アメ");

        // Ctrl+I (Katakana) + Ctrl+M (Commit)
        let ci = bridge
            .process_key_event("win-1", b'i' as u32, 0, IBUS_CONTROL_MASK)
            .unwrap();
        assert_eq!(ci.preedit.text, "アメ");
        let cm = bridge
            .process_key_event("win-1", b'm' as u32, 0, IBUS_CONTROL_MASK)
            .unwrap();
        assert_eq!(cm.commit_text.as_deref(), Some("アメ"));

        // Ctrl+H while Idle passes through to app; while Composing acts as Backspace
        assert!(
            !bridge
                .process_key_event("win-1", b'h' as u32, 0, IBUS_CONTROL_MASK)
                .unwrap()
                .handled
        );
        let _ = type_ascii(&mut bridge, "win-1", "ame");
        let ch = bridge
            .process_key_event("win-1", b'h' as u32, 0, IBUS_CONTROL_MASK)
            .unwrap();
        assert!(ch.handled);
        assert_eq!(ch.preedit.text, "あ");
    }

    #[test]
    fn compound_suggestion_only_allows_particle_free_nouns() {
        assert!(IbusBridge::is_noun_compound_part("くろ", "黒"));
        assert!(IbusBridge::is_noun_compound_part("ねこ", "猫"));
        assert!(IbusBridge::is_noun_compound_part("さーばー", "サーバー"));
        assert!(IbusBridge::is_noun_compound_part("かんり", "管理"));
        assert!(IbusBridge::is_noun_compound_part("えーあい", "AI変換"));

        // Reject particles, verb/adj okurigana, and punctuation
        assert!(!IbusBridge::is_noun_compound_part("ねこが", "猫が"));
        assert!(!IbusBridge::is_noun_compound_part("あめを", "飴を"));
        assert!(!IbusBridge::is_noun_compound_part("の", "の"));
        assert!(!IbusBridge::is_noun_compound_part("たべる", "食べる"));
        assert!(!IbusBridge::is_noun_compound_part("はしった", "走った"));
        assert!(!IbusBridge::is_noun_compound_part("きょう、", "今日、"));
    }

    #[test]
    fn shift_space_inline_cursor_surrounding_and_reconvert() {
        let mut bridge = make_bridge(false);

        // Shift+Space commits fullwidth space while Idle
        let sp = bridge
            .process_key_event("win-p", IBUS_KEY_SPACE, 0, IBUS_SHIFT_MASK)
            .unwrap();
        assert!(sp.handled);
        assert_eq!(sp.commit_text.as_deref(), Some("　"));

        // Surrounding text captures both left_context and right_context
        bridge.set_surrounding_text("win-p", "前文。後文。", 3);
        {
            let ctx = bridge.contexts.get("win-p").unwrap();
            assert_eq!(ctx.left_context, "前文。");
            assert_eq!(ctx.right_context, "後文。");
            assert_eq!(ctx.combined_context(), "前文。 ||| 後文。");
        }

        // Inline cursor movement + Delete in Composing
        let _ = type_ascii(&mut bridge, "win-p", "kasa");
        let l1 = bridge
            .process_key_event("win-p", IBUS_KEY_LEFT, 0, 0)
            .unwrap();
        assert!(l1.handled);
        assert_eq!(l1.preedit.text, "かさ");
        assert_eq!(l1.preedit.cursor_chars, 1);
        let ins = type_ascii(&mut bridge, "win-p", "na");
        assert_eq!(ins.preedit.text, "かなさ");
        assert_eq!(ins.preedit.cursor_chars, 2);
        let del = bridge
            .process_key_event("win-p", IBUS_KEY_DELETE, 0, 0)
            .unwrap();
        assert_eq!(del.preedit.text, "かな");
        let _ = bridge
            .process_key_event("win-p", IBUS_KEY_ESCAPE, 0, 0)
            .unwrap();

        // Reconvert opens popup for selected text
        let rec_json = handle_stdio_command_json(
            &mut bridge,
            &serde_json::json!({
                "type": "reconvert",
                "context_id": "win-p",
                "text": "アメ"
            })
            .to_string(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(rec_json["lookup"]["visible"], serde_json::json!(true));
        let _ = bridge
            .process_key_event("win-p", IBUS_KEY_ESCAPE, 0, 0)
            .unwrap();
    }

    #[test]
    fn segment_editing_shows_focused_segment_only_and_deletes_history() {
        let mut bridge = make_bridge(false);
        let _ = type_ascii(&mut bridge, "win-s", "kyouhahare");
        let conv = bridge
            .process_key_event("win-s", IBUS_KEY_SPACE, 0, 0)
            .unwrap();
        assert_eq!(conv.preedit.spans.len(), 2);

        // Focus segment 1 ("はれ") -> segment_editing popup must show segment-only candidates ("晴れ"/"はれ"), not full sentence!
        let _seg1 = bridge
            .process_key_event("win-s", IBUS_KEY_RIGHT, 0, 0)
            .unwrap();
        let down = bridge
            .process_key_event("win-s", IBUS_KEY_DOWN, 0, 0)
            .unwrap();
        assert!(down.lookup.visible);
        assert!(
            down.lookup
                .candidates
                .iter()
                .all(|c| !c.contains("今日は")),
            "segment_editing candidates must belong only to focused segment: {:?}",
            down.lookup.candidates
        );

        // Bare F7 transforms ONLY focused segment ("はれ" -> "ハレ"), keeping segment 0 ("今日は") intact!
        let f7 = bridge
            .process_key_event("win-s", IBUS_KEY_F7, 0, 0)
            .unwrap();
        assert_eq!(f7.preedit.text, "今日はハレ");
        assert_eq!(f7.preedit.spans.len(), 2);
        assert_eq!(f7.preedit.spans[1].text, "ハレ");

        // Ctrl+Delete removes selected history entry without crashing
        let del_hist = bridge
            .process_key_event("win-s", IBUS_KEY_DELETE, 0, IBUS_CONTROL_MASK)
            .unwrap();
        assert!(del_hist.handled);
    }

    fn type_text_with_shift(bridge: &mut IbusBridge, ctx: &str, s: &str) -> IbusAction {
        let mut last = None;
        for ch in s.chars() {
            let state = if ch.is_ascii_uppercase() {
                IBUS_SHIFT_MASK
            } else {
                0
            };
            let keyval = if ch == ' ' {
                IBUS_KEY_SPACE
            } else {
                ch as u32
            };
            last = Some(bridge.process_key_event(ctx, keyval, 0, state).unwrap());
        }
        last.unwrap()
    }

    fn configure_auto_ascii_bridge(
        bridge: &mut IbusBridge,
        style: &str,
        extra_dict: Vec<crate::config::UserDictEntry>,
    ) {
        let cfg = crate::config::UserConfig {
            prediction_enabled: false,
            inline_prediction_enabled: true,
            inline_prediction_style: style.into(),
            zero_query_prediction_enabled: true,
            auto_ascii_enabled: true,
            learning_history_enabled: true,
            user_dictionary: extra_dict,
            ..crate::config::UserConfig::default()
        };
        bridge.session.apply_user_config(&cfg);
        bridge.config = crate::config::UserConfigHandle::in_memory(cfg);
    }

    #[test]
    fn temp_ascii_shift_multiword_and_converting_chain() {
        let mut bridge = make_bridge(false);
        configure_auto_ascii_bridge(&mut bridge, "chip", vec![]);

        // 1. From Idle: Shift+R u s t Space Shift+C o d e Enter -> "Rust Code", returns to Japanese Idle
        let typed1 = type_text_with_shift(&mut bridge, "win-ta1", "Rust Code");
        assert!(matches!(
            typed1.state.mode,
            InputModeKind::Composing { temp_ascii: true, .. }
        ));
        assert_eq!(typed1.preedit.text, "Rust Code");

        let committed1 = bridge
            .process_key_event("win-ta1", IBUS_KEY_RETURN, 0, 0)
            .unwrap();
        assert_eq!(committed1.commit_text.as_deref(), Some("Rust Code"));
        assert_eq!(committed1.state.mode, InputModeKind::Idle);

        // Next lowercase key starts normal Japanese composition
        let kana_after = bridge
            .process_key_event("win-ta1", b'a' as u32, 0, 0)
            .unwrap();
        assert!(matches!(
            kana_after.state.mode,
            InputModeKind::Composing {
                temp_ascii: false,
                ..
            }
        ));
        assert_eq!(kana_after.preedit.text, "あ");
        let _ = bridge
            .process_key_event("win-ta1", IBUS_KEY_ESCAPE, 0, 0)
            .unwrap();

        // 2. From Converting: commit Japanese and immediately enter temp-ASCII on Shift+R
        let _ = type_ascii(&mut bridge, "win-ta2", "kyouha");
        let conv = bridge
            .process_key_event("win-ta2", IBUS_KEY_SPACE, 0, 0)
            .unwrap();
        assert_eq!(conv.state.mode, InputModeKind::Converting);

        let shift_r = bridge
            .process_key_event("win-ta2", b'R' as u32, 0, IBUS_SHIFT_MASK)
            .unwrap();
        assert_eq!(shift_r.commit_text.as_deref(), Some("今日は"));
        assert_eq!(shift_r.preedit.text, "R");
        assert!(matches!(
            shift_r.state.mode,
            InputModeKind::Composing { temp_ascii: true, .. }
        ));
        let _ = type_text_with_shift(&mut bridge, "win-ta2", "ust");
        let ent = bridge
            .process_key_event("win-ta2", IBUS_KEY_RETURN, 0, 0)
            .unwrap();
        assert_eq!(ent.commit_text.as_deref(), Some("Rust"));
    }

    #[test]
    fn temp_ascii_english_tab_completion_and_ghost_mode() {
        let mut bridge = make_bridge(false);
        let dict = vec![
            crate::config::UserDictEntry {
                reading: "typescript".into(),
                surface: "TypeScript".into(),
            },
            crate::config::UserDictEntry {
                reading: "copilot".into(),
                surface: "Copilot".into(),
            },
        ];
        configure_auto_ascii_bridge(&mut bridge, "chip", dict.clone());

        // Chip mode: "GitHub Co" shows "Copilot" [Tab]
        let typed = type_text_with_shift(&mut bridge, "win-en1", "GitHub Co");
        assert!(typed.lookup.visible);
        assert!(typed.lookup.compact_chip);
        assert_eq!(
            typed.lookup.candidates.first().map(String::as_str),
            Some("Copilot")
        );
        assert_eq!(
            typed.lookup.annotations.first().map(String::as_str),
            Some("Tab")
        );

        // Tab replaces ONLY current word while staying in temp_ascii with no lingering popup
        let tab = bridge
            .process_key_event("win-en1", IBUS_KEY_TAB, 0, 0)
            .unwrap();
        assert_eq!(tab.commit_text, None);
        assert!(matches!(
            tab.state.mode,
            InputModeKind::Composing {
                temp_ascii: true,
                has_predictions: false
            }
        ));
        assert_eq!(tab.preedit.text, "GitHub Copilot");
        assert!(!tab.lookup.visible);

        let ent = bridge
            .process_key_event("win-en1", IBUS_KEY_RETURN, 0, 0)
            .unwrap();
        assert_eq!(ent.commit_text.as_deref(), Some("GitHub Copilot"));

        // Ghost mode: Shift+T y p shows focused "Typ" + ghost "eScript"
        configure_auto_ascii_bridge(&mut bridge, "ghost", dict);
        let ghost = type_text_with_shift(&mut bridge, "win-en2", "Typ");
        assert_eq!(ghost.preedit.text, "TypeScript");
        assert_eq!(ghost.preedit.spans.len(), 2);
        assert_eq!(ghost.preedit.spans[0].text, "Typ");
        assert!(!ghost.preedit.spans[0].ghost);
        assert_eq!(ghost.preedit.spans[1].text, "eScript");
        assert!(ghost.preedit.spans[1].ghost);

        let ghost_tab = bridge
            .process_key_event("win-en2", IBUS_KEY_TAB, 0, 0)
            .unwrap();
        assert_eq!(ghost_tab.commit_text, None);
        assert_eq!(ghost_tab.preedit.text, "TypeScript");
        assert_eq!(ghost_tab.preedit.spans.len(), 1);
        assert!(!ghost_tab.preedit.spans[0].ghost);
        let ent2 = bridge
            .process_key_event("win-en2", IBUS_KEY_RETURN, 0, 0)
            .unwrap();
        assert_eq!(ent2.commit_text.as_deref(), Some("TypeScript"));
    }

    #[test]
    fn temp_ascii_uppercase_mixed_japanese_chip_tab_vs_enter() {
        let mut bridge = make_bridge(false);
        let dict = vec![crate::config::UserDictEntry {
            reading: "げんご".into(),
            surface: "言語".into(),
        }];
        configure_auto_ascii_bridge(&mut bridge, "chip", dict);

        // 1. Shift+A t o Shift+B -> compact chip "AとB" [Tab], Tab commits immediately to Idle
        let atob = type_text_with_shift(&mut bridge, "win-mix", "AtoB");
        assert!(matches!(
            atob.state.mode,
            InputModeKind::Composing { temp_ascii: true, .. }
        ));
        assert!(atob.lookup.visible);
        assert!(atob.lookup.compact_chip);
        assert_eq!(
            atob.lookup.candidates.first().map(String::as_str),
            Some("AとB")
        );
        assert_eq!(
            atob.lookup.annotations.first().map(String::as_str),
            Some("Tab")
        );

        let tab_commit = bridge
            .process_key_event("win-mix", IBUS_KEY_TAB, 0, 0)
            .unwrap();
        assert_eq!(tab_commit.commit_text.as_deref(), Some("AとB"));
        assert_eq!(tab_commit.state.mode, InputModeKind::Idle);

        // 2. Same Shift+A t o Shift+B + Enter -> commits literal "AtoB"
        let _ = type_text_with_shift(&mut bridge, "win-mix", "AtoB");
        let enter_commit = bridge
            .process_key_event("win-mix", IBUS_KEY_RETURN, 0, 0)
            .unwrap();
        assert_eq!(enter_commit.commit_text.as_deref(), Some("AtoB"));
        assert_eq!(enter_commit.state.mode, InputModeKind::Idle);

        // 3. Shift+C g e n g o -> chip "C言語" [Tab], Tab commits "C言語"
        let cg = type_text_with_shift(&mut bridge, "win-mix", "Cgengo");
        assert!(cg.lookup.visible);
        assert_eq!(
            cg.lookup.candidates.first().map(String::as_str),
            Some("C言語")
        );
        assert_eq!(
            cg.lookup.annotations.first().map(String::as_str),
            Some("Tab")
        );
        let cg_tab = bridge
            .process_key_event("win-mix", IBUS_KEY_TAB, 0, 0)
            .unwrap();
        assert_eq!(cg_tab.commit_text.as_deref(), Some("C言語"));
    }

    #[test]
    fn auto_ascii_url_path_command_mention_triggers_and_guards() {
        let mut bridge = make_bridge(false);
        let dict = vec![
            crate::config::UserDictEntry {
                reading: "example".into(),
                surface: "example-org".into(),
            },
            crate::config::UserDictEntry {
                reading: "kaeru".into(),
                surface: "kaeru-tool".into(),
            },
            crate::config::UserDictEntry {
                reading: "yu".into(),
                surface: "yuta".into(),
            },
        ];
        configure_auto_ascii_bridge(&mut bridge, "chip", dict);

        for token in [
            "https://example.com",
            "www.rust-lang.org",
            "./kaeru.sh",
            "/grill-me",
            "@yu",
        ] {
            let typed = type_text_with_shift(&mut bridge, "win-url", token);
            assert!(
                matches!(
                    typed.state.mode,
                    InputModeKind::Composing {
                        temp_ascii: true,
                        has_predictions: false
                    }
                ),
                "expected temp_ascii without predictions for token {token}, got {:?}",
                typed.state.mode
            );
            assert_eq!(typed.preedit.text, token);
            assert!(!typed.lookup.visible);
            assert!(typed.lookup.candidates.is_empty());

            let ent = bridge
                .process_key_event("win-url", IBUS_KEY_RETURN, 0, 0)
                .unwrap();
            assert_eq!(ent.commit_text.as_deref(), Some(token));
        }

        // Standalone "/" or "@" must stay Japanese symbol mode (NOT temp_ascii)
        for ch in ['/', '@'] {
            let act = bridge
                .process_key_event("win-url", ch as u32, 0, 0)
                .unwrap();
            assert!(!matches!(
                act.state.mode,
                InputModeKind::Composing {
                    temp_ascii: true,
                    ..
                }
            ));
            let _ = bridge
                .process_key_event("win-url", IBUS_KEY_RETURN, 0, 0)
                .unwrap();
        }
    }

    #[test]
    fn zero_query_cursor_move_dismissal_via_surrounding_text() {
        let mut bridge = make_bridge(false);
        let dict = vec![crate::config::UserDictEntry {
            reading: "おつかれさまです".into(),
            surface: "お疲れ様です".into(),
        }];
        configure_auto_ascii_bridge(&mut bridge, "chip", dict);

        // Seed pre-commit surrounding context so pre-commit echo window can be tested too
        assert!(!bridge.set_surrounding_text("win-zqc", "先頭、", 3));
        let _ = type_ascii(&mut bridge, "win-zqc", "otsu");
        let zq = bridge
            .process_key_event("win-zqc", IBUS_KEY_TAB, 0, 0)
            .unwrap();
        assert_eq!(zq.commit_text.as_deref(), Some("お疲れ様です"));
        assert!(matches!(zq.state.mode, InputModeKind::ZeroQuery { .. }));

        // 1. Immediate delayed pre-commit echo (<120ms) returns false and preserves post-commit left_context
        assert!(!bridge.set_surrounding_text("win-zqc", "先頭、", 3));
        {
            let ctx = bridge.contexts.get("win-zqc").unwrap();
            assert!(!ctx.zero_query_preds.is_empty());
            assert!(ctx.left_context.ends_with("お疲れ様です"));
        }

        // 2. Post-commit matching anchor echo returns false and keeps zero-query
        assert!(!bridge.set_surrounding_text("win-zqc", "先頭、お疲れ様です", 9));
        assert!(!bridge
            .contexts
            .get("win-zqc")
            .unwrap()
            .zero_query_preds
            .is_empty());

        // 3. Moving caret to a different location returns true, clears zero-query and chain state
        assert!(bridge.set_surrounding_text("win-zqc", "別の文章", 4));
        {
            let ctx = bridge.contexts.get("win-zqc").unwrap();
            assert!(ctx.zero_query_preds.is_empty());
            assert!(ctx.last_chain_surface.is_none());
            assert_eq!(ctx.left_context, "別の文章");
        }
        let tab_idle = bridge
            .process_key_event("win-zqc", IBUS_KEY_TAB, 0, 0)
            .unwrap();
        assert!(!tab_idle.handled);
    }
}
