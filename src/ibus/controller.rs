//! OS-agnostic stateful IME controller shared across macOS (IMK), Windows (TSF), and Linux (IBus).
use super::protocol::*;
use crate::interaction::Session;
use crate::{InputKind, Request};
use kaeru_engine::{
    apply_kana_transform, ImeKey, ImeModifiers, InputCommand, InputKeyFsm, InputModeKind,
    KanaTransform,
};
use serde_json::{json, Value};
use std::collections::HashMap;

/// Alias clarifying that `IbusBridge` is the OS-agnostic 3-platform IME controller.
pub type ImeController = IbusBridge;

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

#[derive(Clone, Debug, PartialEq, Eq)]
enum DirectEnglishSuggestion {
    /// Apple Sonoma / Cursor style prefix completion (`imple` -> pill `implementation`, Tab commits full word).
    Completion { full_word: String },
    /// Apple macOS/iOS Auto-Correction style typo suggestion (`definately` -> pill `→ definitely`,
    /// Tab replaces the active marked word in-place with zero `delete_surrounding_chars` and arms
    /// 1-key Backspace undo; Space always commits the typed word untouched).
    Typo { raw_word: String, corrected: String },
}

#[derive(Clone, Debug, Default)]
struct DirectEnglishState {
    word_buf: String,
    poisoned_token: bool,
    suggestion: Option<DirectEnglishSuggestion>,
    suppressed_word: Option<String>,
    pending_undo: Option<(String, String)>,
    ai_pred_pending: bool,
}

impl DirectEnglishState {
    fn clear_all(&mut self) {
        self.word_buf.clear();
        self.poisoned_token = false;
        self.suggestion = None;
        self.suppressed_word = None;
        self.pending_undo = None;
        self.ai_pred_pending = false;
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct ContextState {
    composition_id: u64,
    purpose_sensitive: bool,
    hint_private: bool,
    direct_mode: bool,
    client_app_id: String,
    direct_english: DirectEnglishState,
    pub(super) left_context: String,
    pub(super) right_context: String,
    last_commit: Option<(String, String, std::time::Instant)>,
    pub(super) last_chain_surface: Option<String>,
    last_conv_record: Option<LastConvRecord>,
    pending_retro_fix: Option<PendingRetroFix>,
    pub(super) zero_query_preds: Vec<String>,
    zero_query_selected: Option<usize>,
    zero_query_expanded: bool,
    zero_query_ai_pending: bool,
    pub(super) zero_query_expires_at: Option<std::time::Instant>,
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
        self.zero_query_ai_pending = false;
        self.zero_query_expires_at = None;
        self.zero_query_anchor_tail = None;
        self.zero_query_pre_commit_tail = None;
        self.zero_query_created_at = None;
    }

    pub(super) fn combined_context(&self) -> String {
        if self.right_context.is_empty() {
            self.left_context.clone()
        } else {
            format!("{} ||| {}", self.left_context, self.right_context)
        }
    }

    pub(super) fn append_context(&mut self, text: &str) {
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
    pub(super) config: crate::config::UserConfigHandle,
    stats: crate::stats::StatsTracker,
    last_ai_counted_rev: u64,
    pub(super) contexts: HashMap<String, ContextState>,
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
        act.delete_expected_text = Some(combined_old);
        act.dismiss_ui = true;
        Some(act)
    }

    pub(super) fn is_noun_compound_part(reading: &str, surface: &str) -> bool {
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
            delete_expected_text: None,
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
            delete_expected_text: None,
                commit_text,
                preedit: PreeditView {
                    visible: true,
                    text: top.clone(),
                    cursor_chars: 0,
                    spans: vec![PreeditSpan {
                        text: top,
                        focused: false,
                        ghost: true,
                        no_underline: false,
                    }],
                    ghost_display: None,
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
            delete_expected_text: None,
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
            delete_expected_text: None,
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
            && !self.inline_assist_suppressed(context_id, &cfg)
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
        let want_ai_zero_query = self.session.is_v2()
            && cfg.ai_rerank_enabled
            && !private
            && preds.len() < 3
            && kaeru_engine::can_trigger_zero_query(&left_ctx);
        if preds.is_empty() && !want_ai_zero_query {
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
            ctx.zero_query_ai_pending = want_ai_zero_query;
            let now = std::time::Instant::now();
            ctx.zero_query_created_at = Some(now);
            ctx.zero_query_expires_at = if !ctx.zero_query_preds.is_empty() {
                Some(now + std::time::Duration::from_millis(u64::from(ZERO_QUERY_TTL_MS)))
            } else {
                None
            };
            ctx.zero_query_anchor_tail = Some(anchor_tail);
            ctx.zero_query_pre_commit_tail = pre_commit_tail;
        }
        if self
            .contexts
            .get(context_id)
            .is_some_and(|c| c.zero_query_preds.is_empty())
        {
            let mut act = self.empty_action(context_id, true, Some(committed));
            act.poll_after_ms = Some(120);
            return act;
        }
        let mut act = self.build_zero_query_action(context_id, Some(committed));
        if want_ai_zero_query {
            act.poll_after_ms = Some(120);
        }
        act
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
                    no_underline: false,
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
                            no_underline: false,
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
                no_underline: false,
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
            delete_expected_text: None,
            commit_text,
            preedit: PreeditView {
                visible: !full_preedit.is_empty(),
                text: full_preedit,
                cursor_chars,
                spans,
                ghost_display: None,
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
                no_underline: false,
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
                        no_underline: false,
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
            delete_expected_text: None,
            commit_text,
            preedit: PreeditView {
                visible: !preedit_text.is_empty(),
                text: preedit_text,
                cursor_chars,
                spans: preedit_spans,
                ghost_display: None,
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

    /// Records the active host application identifier (macOS bundle ID, Windows exe name, or
    /// Linux IBus client name) so terminal/IDE apps can keep native Tab completion uncontested.
    pub fn set_client_app(&mut self, context_id: &str, app_id: &str) {
        self.ensure_active_context(context_id);
        if let Some(ctx) = self.contexts.get_mut(context_id) {
            ctx.client_app_id = app_id.trim().to_string();
        }
    }

    fn inline_assist_suppressed(&self, context_id: &str, cfg: &crate::config::UserConfig) -> bool {
        self.contexts
            .get(context_id)
            .is_some_and(|c| cfg.is_inline_prediction_excluded(&c.client_app_id))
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
        let mut committed: Option<String> = None;
        if let Some(ctx) = self.contexts.get_mut(context_id) {
            if matches!(ctx.mode, ContextMode::Converting(_)) {
                self.session.cancel();
            }
            if !ctx.direct_english.word_buf.is_empty() {
                committed = Some(std::mem::take(&mut ctx.direct_english.word_buf));
            }
            ctx.mode = ContextMode::Idle;
            ctx.last_commit = None;
            ctx.last_chain_surface = None;
            ctx.direct_english.clear_all();
            ctx.left_context.clear();
            ctx.right_context.clear();
            ctx.clear_zero_query();
        }
        if self.active_context.as_deref() == Some(context_id) {
            self.active_context = None;
            self.session.clear_v2_commit_chain();
        }
        let mut act = self.empty_action(context_id, true, committed);
        act.dismiss_ui = true;
        act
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
            ctx.direct_english.clear_all();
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
        // Only sync surrounding text while Idle and not composing an inline English word.
        if !matches!(ctx.mode, ContextMode::Idle) || !ctx.direct_english.word_buf.is_empty() {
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

        if !ctx.zero_query_preds.is_empty() || ctx.zero_query_ai_pending {
            let had_visible = !ctx.zero_query_preds.is_empty();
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
            return had_visible;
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
                            && comp.pred_reading.chars().count() >= 2
                        {
                            let mut neural_preds = self.session.predict_v2_japanese_neural(
                                &comp.pred_reading,
                                &left_context,
                                private,
                                2,
                            );
                            if comp.pred_reading.chars().count() >= 3 {
                                for cont in self.session.predict_v2_continuations(
                                    &comp.pred_reading,
                                    &left_context,
                                    top_surface.as_deref(),
                                    private,
                                    2,
                                ) {
                                    if !neural_preds.contains(&cont) {
                                        neural_preds.push(cont);
                                    }
                                }
                            }
                            if !neural_preds.is_empty() {
                                let keep_top = if comp.pred_reading.chars().count() >= 5 {
                                    1
                                } else {
                                    2
                                };
                                let mut insert_pos = comp.predictions.len().min(keep_top);
                                for cand in neural_preds {
                                    if !comp.predictions.contains(&cand) {
                                        comp.predictions.insert(insert_pos, cand);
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
                // 1. Debounced Kaeru v2 neural English contextual completion (`I am not huma` -> `human`,
                //    `Please let me kn` -> `know`, `git com` -> `commit`) when typing pauses briefly.
                if ctx.direct_mode && ctx.direct_english.ai_pred_pending {
                    ctx.direct_english.ai_pred_pending = false;
                    let word = ctx.direct_english.word_buf.clone();
                    let suppressed = ctx.direct_english.suppressed_word.clone();
                    let cur_sugg = ctx.direct_english.suggestion.clone();
                    let is_typo = matches!(cur_sugg, Some(DirectEnglishSuggestion::Typo { .. }));
                    if !purpose_sensitive
                        && !private
                        && cfg.ai_rerank_enabled
                        && cfg.inline_prediction_enabled
                        && !word.is_empty()
                        && !is_typo
                        && suppressed.as_deref() != Some(word.as_str())
                    {
                        if let Some(nn_word) = self.session.predict_v2_english_neural(
                            &left_context,
                            &word,
                            private,
                            &cfg.user_dictionary,
                        ) {
                            let next_sugg = DirectEnglishSuggestion::Completion { full_word: nn_word };
                            if cur_sugg.as_ref() != Some(&next_sugg) {
                                if let Some(c) = self.contexts.get_mut(context_id) {
                                    c.direct_english.suggestion = Some(next_sugg.clone());
                                }
                                return Ok(self.build_direct_english_word_action(
                                    context_id,
                                    word,
                                    Some(&next_sugg),
                                    false,
                                ));
                            }
                        }
                    }
                    return Ok(self.empty_action(context_id, false, None));
                }

                // 2. Debounced Kaeru v2 neural Zero-Query next-phrase prediction after a Japanese commit
                //    (`ご確認よろしく` -> `お願いします。`, `今日は天気が` -> `良かったので`).
                if ctx.zero_query_ai_pending && !ctx.direct_mode {
                    ctx.zero_query_ai_pending = false;
                    let limit = cfg.prediction_limit.clamp(1, 6);
                    if !purpose_sensitive
                        && !private
                        && cfg.ai_rerank_enabled
                        && cfg.inline_prediction_enabled
                        && cfg.zero_query_prediction_enabled
                    {
                        let nn_preds = self
                            .session
                            .zero_query_neural_predictions(&left_context, private, 3);
                        let mut added = false;
                        if let Some(c) = self.contexts.get_mut(context_id) {
                            for p in nn_preds {
                                if c.zero_query_preds.len() >= limit {
                                    break;
                                }
                                if !c.zero_query_preds.contains(&p) {
                                    c.zero_query_preds.push(p);
                                    added = true;
                                }
                            }
                            if added {
                                let now = std::time::Instant::now();
                                if c.zero_query_created_at.is_none() {
                                    c.zero_query_created_at = Some(now);
                                }
                                c.zero_query_expires_at = Some(
                                    now + std::time::Duration::from_millis(u64::from(
                                        ZERO_QUERY_TTL_MS,
                                    )),
                                );
                            }
                        }
                        if added {
                            return Ok(self.build_zero_query_action(context_id, None));
                        }
                    }
                }

                // 3. Zero-query TTL expiration check
                if let Some(c) = self.contexts.get_mut(context_id) {
                    if !c.zero_query_preds.is_empty() {
                        let now = std::time::Instant::now();
                        if c.zero_query_expires_at.is_some_and(|exp| now >= exp) {
                            c.clear_zero_query();
                            let mut act = self.empty_action(context_id, true, None);
                            act.dismiss_ui = true;
                            return Ok(act);
                        }
                        let rem_ms = c.zero_query_expires_at.map(|exp| {
                            (exp.saturating_duration_since(now).as_millis() as u32)
                                .clamp(50, ZERO_QUERY_TTL_MS)
                        });
                        let mut act = self.empty_action(context_id, false, None);
                        act.poll_after_ms = rem_ms;
                        return Ok(act);
                    }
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

    fn last_ascii_word(text: &str) -> Option<String> {
        text.split(|c: char| !c.is_ascii_alphabetic())
            .rev()
            .find(|w| !w.is_empty())
            .map(|w| w.to_ascii_lowercase())
    }

    fn compute_direct_english_suggestion(
        eng: &kaeru_engine::EnglishAssist,
        left_context: &str,
        word: &str,
        user_dict: &[crate::config::UserDictEntry],
    ) -> Option<DirectEnglishSuggestion> {
        if word.len() < 3 || !word.bytes().all(|b| b.is_ascii_alphabetic()) {
            return None;
        }
        // Never touch ALL-CAPS acronyms (`CPU`, `GPU`, `API`, `README`).
        if word.len() <= 10 && word.bytes().all(|b| b.is_ascii_uppercase()) {
            return None;
        }

        let prev_word = Self::last_ascii_word(left_context);

        // 1. Find the strongest contextual inline prefix completion (`imple` -> `implementation`,
        //    `pull req` -> `request`) along with its frequency score.
        let mut best_completion: Option<(DirectEnglishSuggestion, f32, bool)> = None;
        let is_short_common_complete =
            word.len() <= 4 && eng.word_log_freq(word).is_some_and(|lf| lf >= 16.5);
        if !is_short_common_complete {
            let low = word.to_ascii_lowercase();
            for entry in user_dict {
                if !entry.surface.is_ascii()
                    || entry.surface.len() < word.len() + 2
                    || !entry.surface.bytes().all(|b| b.is_ascii_alphabetic())
                {
                    continue;
                }
                if entry.surface.to_ascii_lowercase().starts_with(&low) {
                    let cased = kaeru_engine::apply_word_case(word, &entry.surface);
                    if cased.len() >= word.len() + 2 {
                        best_completion = Some((
                            DirectEnglishSuggestion::Completion { full_word: cased },
                            30.0,
                            true,
                        ));
                        break;
                    }
                }
            }

            if best_completion.is_none() {
                for (cand, score, matched_bigram) in eng.predict_words_scored(left_context, word, 4)
                {
                    if cand.len() < word.len() + 2 {
                        continue;
                    }
                    if !cand.to_ascii_lowercase().starts_with(&low) {
                        continue;
                    }
                    if !matched_bigram && score < 14.5 {
                        continue;
                    }
                    let cand_lf = eng.word_log_freq(&cand).unwrap_or(score);
                    best_completion = Some((
                        DirectEnglishSuggestion::Completion { full_word: cand },
                        cand_lf,
                        matched_bigram,
                    ));
                    break;
                }
            }
        }

        // 2. High-confidence typo suggestion (`definately`, `recieve`, `teh`, `wrold`), applied
        //    explicitly via Tab in-place on the active marked word (zero surrounding-text delete,
        //    works identically in Chrome, Electron, Safari, Notes, Windows, and Linux!).
        let is_human = eng.is_known_human_typo(word);
        if is_human
            || (best_completion.is_none()
                && eng.has_dist1_common_typo(prev_word.as_deref(), word))
        {
            let corrected = eng.correct_word(prev_word.as_deref(), word);
            if !corrected.eq_ignore_ascii_case(word) {
                let typo_wins = match &best_completion {
                    None => true,
                    Some((_, prefix_lf, matched_bigram)) => {
                        !matched_bigram
                            && is_human
                            && eng
                                .word_log_freq(&corrected)
                                .is_some_and(|typo_lf| typo_lf >= *prefix_lf + 3.5)
                    }
                };
                if typo_wins {
                    return Some(DirectEnglishSuggestion::Typo {
                        raw_word: word.to_string(),
                        corrected,
                    });
                }
            }
        }

        best_completion.map(|(sugg, _, _)| sugg)
    }

    fn build_direct_english_word_action(
        &self,
        context_id: &str,
        word: String,
        suggestion: Option<&DirectEnglishSuggestion>,
        dismiss_ui: bool,
    ) -> IbusAction {
        let mut act = self.empty_action(context_id, true, None);
        if word.is_empty() {
            act.dismiss_ui = true;
            return act;
        }
        let ghost_display = suggestion.map(|sugg| match sugg {
            DirectEnglishSuggestion::Completion { full_word } => full_word.clone(),
            DirectEnglishSuggestion::Typo { corrected, .. } => format!("→ {corrected}"),
        });
        let cursor_chars = word.chars().count() as u32;
        act.preedit = PreeditView {
            visible: true,
            text: word.clone(),
            cursor_chars,
            spans: vec![PreeditSpan {
                text: word,
                focused: false,
                ghost: false,
                no_underline: true,
            }],
            ghost_display,
        };
        if dismiss_ui {
            act.dismiss_ui = true;
        }
        act
    }

    fn flush_direct_english_word(&mut self, context_id: &str, handled: bool) -> Option<IbusAction> {
        let (committed, had_ghost) = {
            let ctx = self.contexts.get_mut(context_id)?;
            let had = ctx.direct_english.suggestion.is_some();
            let w = if !ctx.direct_english.word_buf.is_empty() {
                let w = std::mem::take(&mut ctx.direct_english.word_buf);
                ctx.append_context(&w);
                Some(w)
            } else {
                None
            };
            ctx.direct_english.clear_all();
            (w, had)
        };
        if committed.is_some() || had_ghost {
            let mut act = self.empty_action(context_id, handled, committed);
            act.dismiss_ui = true;
            Some(act)
        } else {
            None
        }
    }

    fn handle_direct_english_key(
        &mut self,
        context_id: &str,
        key: ImeKey,
        mods: ImeModifiers,
        cfg: &crate::config::UserConfig,
    ) -> Option<IbusAction> {
        if !cfg.inline_prediction_enabled || self.inline_assist_suppressed(context_id, cfg) {
            return self.flush_direct_english_word(context_id, false);
        }

        if mods.is_release {
            return None;
        }

        if mods.ctrl || mods.alt || mods.super_or_meta {
            return self.flush_direct_english_word(context_id, false);
        }

        self.session.english_assist()?;

        match key {
            ImeKey::Tab if !mods.shift => {
                let sugg = self
                    .contexts
                    .get(context_id)
                    .and_then(|c| c.direct_english.suggestion.clone());
                match sugg {
                    Some(DirectEnglishSuggestion::Completion { full_word }) => {
                        if let Some(ctx) = self.contexts.get_mut(context_id) {
                            ctx.append_context(&full_word);
                            ctx.direct_english.clear_all();
                        }
                        let mut act = self.empty_action(context_id, true, Some(full_word));
                        act.dismiss_ui = true;
                        Some(act)
                    }
                    Some(DirectEnglishSuggestion::Typo {
                        raw_word,
                        corrected,
                    }) => {
                        if let Some(ctx) = self.contexts.get_mut(context_id) {
                            ctx.direct_english.word_buf = corrected.clone();
                            ctx.direct_english.suggestion = None;
                            ctx.direct_english.suppressed_word = None;
                            ctx.direct_english.pending_undo =
                                Some((raw_word, corrected.clone()));
                        }
                        // Replace the active marked word in-place (`delete_surrounding_chars == 0`)
                        // and keep it marked while 1-key Backspace undo is armed!
                        Some(self.build_direct_english_word_action(
                            context_id,
                            corrected,
                            None,
                            true,
                        ))
                    }
                    None => self.flush_direct_english_word(context_id, false),
                }
            }
            ImeKey::Escape => {
                let (had_sugg, word_buf) = {
                    let ctx = self.contexts.get_mut(context_id)?;
                    if ctx.direct_english.suggestion.is_some() {
                        let suppressed = ctx.direct_english.word_buf.clone();
                        ctx.direct_english.suggestion = None;
                        ctx.direct_english.suppressed_word = Some(suppressed.clone());
                        ctx.direct_english.pending_undo = None;
                        (true, suppressed)
                    } else {
                        ctx.direct_english.pending_undo = None;
                        (false, ctx.direct_english.word_buf.clone())
                    }
                };
                if had_sugg {
                    Some(self.build_direct_english_word_action(
                        context_id, word_buf, None, true,
                    ))
                } else {
                    self.flush_direct_english_word(context_id, false)
                }
            }
            ImeKey::Space => {
                // Space NEVER silently rewrites words: if composing an English word, commit
                // `<word> ` atomically via standard `commit_text` (zero `delete_surrounding_chars`);
                // otherwise pass Space straight through untouched.
                let committed = if let Some(ctx) = self.contexts.get_mut(context_id) {
                    let out = if !ctx.direct_english.word_buf.is_empty() {
                        let w = std::mem::take(&mut ctx.direct_english.word_buf);
                        let with_sp = format!("{w} ");
                        ctx.append_context(&with_sp);
                        Some(with_sp)
                    } else {
                        ctx.append_context(" ");
                        None
                    };
                    ctx.direct_english.poisoned_token = false;
                    ctx.direct_english.suggestion = None;
                    ctx.direct_english.suppressed_word = None;
                    ctx.direct_english.pending_undo = None;
                    out
                } else {
                    None
                };
                if let Some(text) = committed {
                    let mut act = self.empty_action(context_id, true, Some(text));
                    act.dismiss_ui = true;
                    Some(act)
                } else {
                    None
                }
            }
            ImeKey::Backspace => {
                let pending = self
                    .contexts
                    .get_mut(context_id)
                    .and_then(|c| c.direct_english.pending_undo.take());
                if let Some((raw_word, _corrected)) = pending {
                    if let Some(ctx) = self.contexts.get_mut(context_id) {
                        ctx.direct_english.word_buf = raw_word.clone();
                        ctx.direct_english.poisoned_token = false;
                        ctx.direct_english.suggestion = None;
                        ctx.direct_english.suppressed_word = Some(raw_word.clone());
                    }
                    // Revert the active marked word in-place (`delete_surrounding_chars == 0`)!
                    return Some(self.build_direct_english_word_action(
                        context_id, raw_word, None, true,
                    ));
                }
                let (had_word, had_ghost, word_after, left_ctx, suppressed) = {
                    let ctx = self.contexts.get_mut(context_id)?;
                    let had_w = !ctx.direct_english.word_buf.is_empty();
                    let had_g = ctx.direct_english.suggestion.is_some();
                    if had_w {
                        ctx.direct_english.word_buf.pop();
                        if ctx.direct_english.word_buf.is_empty() {
                            ctx.direct_english.suggestion = None;
                            ctx.direct_english.suppressed_word = None;
                        }
                    } else {
                        ctx.direct_english.poisoned_token = false;
                    }
                    (
                        had_w,
                        had_g,
                        ctx.direct_english.word_buf.clone(),
                        ctx.left_context.clone(),
                        ctx.direct_english.suppressed_word.clone(),
                    )
                };
                if !had_word {
                    return None;
                }
                if word_after.is_empty() {
                    let mut act = self.empty_action(context_id, true, None);
                    act.dismiss_ui = true;
                    return Some(act);
                }
                let next_sugg = if suppressed.as_deref() == Some(word_after.as_str()) {
                    None
                } else {
                    self.session.english_assist().and_then(|eng| {
                        Self::compute_direct_english_suggestion(
                            eng,
                            &left_ctx,
                            &word_after,
                            &cfg.user_dictionary,
                        )
                    })
                };
                let want_ai_en = self.session.is_v2()
                    && cfg.ai_rerank_enabled
                    && word_after.len() >= 2
                    && suppressed.as_deref() != Some(word_after.as_str())
                    && !matches!(next_sugg, Some(DirectEnglishSuggestion::Typo { .. }))
                    && self
                        .contexts
                        .get(context_id)
                        .is_some_and(|c| !c.hint_private && !c.purpose_sensitive);
                if let Some(ctx) = self.contexts.get_mut(context_id) {
                    ctx.direct_english.suggestion = next_sugg.clone();
                    ctx.direct_english.ai_pred_pending = want_ai_en;
                }
                let mut act = self.build_direct_english_word_action(
                    context_id,
                    word_after,
                    next_sugg.as_ref(),
                    next_sugg.is_none() && had_ghost,
                );
                if want_ai_en {
                    act.poll_after_ms = Some(90);
                }
                Some(act)
            }
            ImeKey::Char(ch) | ImeKey::DigitSelect(_, ch) => {
                if ch.is_ascii_alphabetic() {
                    let (word_after, overflow_commit, left_ctx, suppressed, had_ghost) = {
                        let ctx = self.contexts.get_mut(context_id)?;
                        ctx.direct_english.pending_undo = None;
                        ctx.direct_english.ai_pred_pending = false;
                        let had = ctx.direct_english.suggestion.is_some();
                        if ctx.direct_english.poisoned_token {
                            return None;
                        }
                        if ctx.direct_english.word_buf.len() >= 32 {
                            let mut w = std::mem::take(&mut ctx.direct_english.word_buf);
                            w.push(ch);
                            ctx.append_context(&w);
                            ctx.direct_english.poisoned_token = true;
                            ctx.direct_english.suggestion = None;
                            ctx.direct_english.suppressed_word = None;
                            (String::new(), Some(w), String::new(), None, had)
                        } else {
                            ctx.direct_english.word_buf.push(ch);
                            if ctx.direct_english.suppressed_word.as_deref()
                                != Some(ctx.direct_english.word_buf.as_str())
                            {
                                ctx.direct_english.suppressed_word = None;
                            }
                            (
                                ctx.direct_english.word_buf.clone(),
                                None,
                                ctx.left_context.clone(),
                                ctx.direct_english.suppressed_word.clone(),
                                had,
                            )
                        }
                    };
                    if let Some(committed) = overflow_commit {
                        let mut act = self.empty_action(context_id, true, Some(committed));
                        act.dismiss_ui = true;
                        return Some(act);
                    }
                    let next_sugg = if suppressed.as_deref() == Some(word_after.as_str()) {
                        None
                    } else {
                        self.session.english_assist().and_then(|eng| {
                            Self::compute_direct_english_suggestion(
                                eng,
                                &left_ctx,
                                &word_after,
                                &cfg.user_dictionary,
                            )
                        })
                    };
                    let want_ai_en = self.session.is_v2()
                        && cfg.ai_rerank_enabled
                        && word_after.len() >= 2
                        && suppressed.as_deref() != Some(word_after.as_str())
                        && !matches!(next_sugg, Some(DirectEnglishSuggestion::Typo { .. }))
                        && self
                            .contexts
                            .get(context_id)
                            .is_some_and(|c| !c.hint_private && !c.purpose_sensitive);
                    if let Some(ctx) = self.contexts.get_mut(context_id) {
                        ctx.direct_english.suggestion = next_sugg.clone();
                        ctx.direct_english.ai_pred_pending = want_ai_en;
                    }
                    let mut act = self.build_direct_english_word_action(
                        context_id,
                        word_after,
                        next_sugg.as_ref(),
                        next_sugg.is_none() && had_ghost,
                    );
                    if want_ai_en {
                        act.poll_after_ms = Some(90);
                    }
                    Some(act)
                } else {
                    let is_poison_char = ch.is_ascii_alphanumeric()
                        || matches!(ch, '_' | '/' | '.' | ':' | '@' | '-' | '\'' | '~');
                    let committed = {
                        let ctx = self.contexts.get_mut(context_id)?;
                        ctx.direct_english.pending_undo = None;
                        ctx.direct_english.suggestion = None;
                        ctx.direct_english.suppressed_word = None;
                        ctx.direct_english.poisoned_token = is_poison_char;
                        if !ctx.direct_english.word_buf.is_empty() {
                            let mut w = std::mem::take(&mut ctx.direct_english.word_buf);
                            w.push(ch);
                            ctx.append_context(&w);
                            Some(w)
                        } else {
                            if !is_poison_char {
                                let mut s = String::new();
                                s.push(ch);
                                ctx.append_context(&s);
                            }
                            None
                        }
                    };
                    if let Some(text) = committed {
                        let mut act = self.empty_action(context_id, true, Some(text));
                        act.dismiss_ui = true;
                        Some(act)
                    } else {
                        None
                    }
                }
            }
            _ => self.flush_direct_english_word(context_id, false),
        }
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
            ContextMode::Idle => {
                if !ctx.direct_english.word_buf.is_empty() {
                    Some(std::mem::take(&mut ctx.direct_english.word_buf))
                } else {
                    None
                }
            }
        };
        if let Some(ref c) = committed {
            ctx.append_context(c);
        }
        ctx.mode = ContextMode::Idle;
        ctx.clear_zero_query();
        ctx.last_chain_surface = None;
        ctx.direct_english.clear_all();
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
        if mods.is_release {
            return Ok(self.empty_action(context_id, false, None));
        }
        if mods.super_or_meta {
            if let Some(flushed) = self.flush_direct_english_word(context_id, false) {
                return Ok(flushed);
            }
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
                if direct_mode && !purpose_sensitive {
                    if let Some(eng_action) =
                        self.handle_direct_english_key(context_id, key, mods, &cfg)
                    {
                        return Ok(eng_action);
                    }
                }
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
                if cfg.live_conversion_enabled && !comp.temp_ascii {
                    // In Live Conversion mode, Tab opens full conversion candidates instead of a
                    // minimal 3-item LivePreview list.
                    let reading = comp.buf.finish();
                    let raw_ascii = comp.buf.raw_ascii().to_string();
                    if reading.is_empty() {
                        return Ok(self.empty_action(context_id, true, None));
                    }
                    let (combined_context, private, comp_id) = {
                        let ctx = self.contexts.get(context_id).unwrap();
                        (ctx.combined_context(), ctx.hint_private, ctx.composition_id)
                    };
                    let snap = self.session.submit_unified_with_raw_ascii(
                        Request {
                            reading: reading.clone(),
                            context: combined_context,
                            kind: InputKind::Normal,
                            private,
                        },
                        &raw_ascii,
                        &cfg.user_dictionary,
                        false,
                        true,
                    )?;
                    let revision = snap["revision"].as_u64().unwrap_or(0);
                    let conv = ConvertingState {
                        reading,
                        raw_ascii,
                        revision,
                        snapshot: snap,
                        selected: 0,
                        navigating: true,
                        lookup_visible: true,
                    };
                    let action = Self::build_converting_action(context_id, comp_id, &conv, None);
                    self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Converting(conv);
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
                    lookup_visible: cfg.live_conversion_enabled
                        || !cfg.show_candidates_on_second_space
                        || key == ImeKey::Down,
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
                self.finish_converting_commit_all(context_id, conv)
            }
            InputCommand::ConvertingPartialCommit => {
                let ContextMode::Converting(conv) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                let detail = conv.snapshot["detail"].as_str().unwrap_or("");
                let focused = conv.snapshot["focused_segment"].as_u64().unwrap_or(0) as usize;
                let seg_arr_opt = if detail == "segment_editing" {
                    conv.snapshot["segments"].as_array()
                } else {
                    conv.snapshot["candidate_segments"]
                        .get(conv.selected)
                        .and_then(|v| v.as_array())
                        .or_else(|| conv.snapshot["segments"].as_array())
                };
                let Some(segs) = seg_arr_opt.filter(|s| s.len() > 1 && focused + 1 < s.len())
                else {
                    return self.finish_converting_commit_all(context_id, conv);
                };

                let mut committed_prefix = String::new();
                let mut committed_reading = String::new();
                for (i, seg) in segs.iter().enumerate().take(focused + 1) {
                    let r = seg["reading"].as_str().unwrap_or("");
                    committed_reading.push_str(r);
                    let t = if detail == "segment_editing" && i == focused {
                        seg["candidates"]
                            .as_array()
                            .and_then(|c| c.get(conv.selected))
                            .and_then(|c| c["text"].as_str())
                            .or_else(|| seg["selected_text"].as_str())
                            .unwrap_or(r)
                    } else {
                        seg["selected_text"].as_str().unwrap_or(r)
                    };
                    committed_prefix.push_str(t);
                }
                let mut tail_reading = String::new();
                for seg in segs.iter().skip(focused + 1) {
                    if let Some(r) = seg["reading"].as_str() {
                        tail_reading.push_str(r);
                    }
                }
                if committed_prefix.is_empty() || tail_reading.is_empty() {
                    return self.finish_converting_commit_all(context_id, conv);
                }

                self.session.cancel();
                let (combined_context, private, comp_id) = {
                    let ctx = self.contexts.get_mut(context_id).unwrap();
                    ctx.append_context(&committed_prefix);
                    ctx.composition_id = ctx.composition_id.wrapping_add(1);
                    (ctx.combined_context(), ctx.hint_private, ctx.composition_id)
                };
                self.record_commit_side_effects(
                    context_id,
                    Some(&committed_reading),
                    &committed_prefix,
                    true,
                );
                let next_snap = self.session.submit_unified_with_raw_ascii(
                    Request {
                        reading: tail_reading.clone(),
                        context: combined_context,
                        kind: InputKind::Normal,
                        private,
                    },
                    "",
                    &cfg.user_dictionary,
                    false,
                    true,
                )?;
                let next_rev = next_snap["revision"].as_u64().unwrap_or(0);
                let next_conv = ConvertingState {
                    reading: tail_reading,
                    raw_ascii: String::new(),
                    revision: next_rev,
                    snapshot: next_snap,
                    selected: 0,
                    navigating: false,
                    lookup_visible: false,
                };
                let action = Self::build_converting_action(
                    context_id,
                    comp_id,
                    &next_conv,
                    Some(committed_prefix),
                );
                self.contexts.get_mut(context_id).unwrap().mode =
                    ContextMode::Converting(next_conv);
                Ok(action)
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

    fn finish_converting_commit_all(
        &mut self,
        context_id: &str,
        conv: ConvertingState,
    ) -> Result<IbusAction, String> {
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

