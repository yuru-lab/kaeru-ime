//! OS-agnostic stateful IME controller shared across macOS (IMK), Windows (TSF), and Linux (IBus).
use super::lookup_fsm::{
    build_candidate_tabs, CandidateCursor, CandidateTab, LookupEvent, PageDirection, TabSlice,
};
use super::prediction::{fresh, Event, Prediction, Predictions, Request as Kind};
use super::protocol::*;
use crate::interaction::Session;
use crate::{InputKind, Request};
use kaeru_engine::{ImeKey, ImeModifiers, InputCommand, InputKeyFsm, InputModeKind, KanaTransform};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Instant;

/// Alias clarifying that `IbusBridge` is the OS-agnostic 3-platform IME controller.
pub type ImeController = IbusBridge;

#[derive(Clone, Debug, Default)]
struct ComposingState {
    buf: PreeditBuffer,
    prediction: Prediction,
    temp_ascii: bool,
    temp_ascii_mixed_mode: bool,
}

const LIVE_READING_LEN: std::ops::RangeInclusive<usize> = 3..=256;

impl ComposingState {
    fn lookup_reading(&self, v2: bool) -> String {
        if v2 && self.buf.has_interior_ascii() {
            // A letter after the cursor is part of the reading, even at the end of the text.
            let mut reading = self.buf.display_text();
            reading.truncate(reading.len() - self.buf.pending_ascii_tail(false).len());
            return reading;
        }
        self.buf
            .kana_for_lookup(v2 && !self.buf.kana_prefix().is_empty())
    }

    fn completing_ascii_word(&self) -> bool {
        self.temp_ascii && !self.temp_ascii_mixed_mode && !self.prediction.is_transform()
    }

    fn apply_ascii_choice(&mut self, idx: usize) {
        let Some(text) = self.prediction.words().get(idx) else {
            return;
        };
        if self.prediction.is_transform() {
            self.buf = PreeditBuffer::from_raw_ascii(text.clone());
        } else if self.completing_ascii_word() {
            self.buf.replace_current_word_before_cursor(text);
        }
    }
}

#[derive(Clone, Debug)]
struct ConvertingState {
    view_id: u64,
    // finish() resolves the entire reading into kana_prefix without losing valid keystrokes.
    buf: PreeditBuffer,
    revision: u64,
    snapshot: Value,
    cursor: CandidateCursor,
    navigating: bool,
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
enum PendingRetroFix {
    Review {
        previous: LastConvRecord,
        right_context: String,
    },
    AwaitingDelivery {
        reading: String,
        surface: String,
        at: Instant,
    },
}

enum AfterCommit {
    Idle,
    Start(char),
    SwitchMode,
}

/// Only the active Session can learn a conversion. Other sources must supply
/// their own verified reading, or none for a literal or unverified completion.
enum CommitSource<'a> {
    Conversion(&'a ConvertingState),
    Prediction(&'a Prediction),
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum DirectEnglishSuggestion {
    /// Apple Sonoma / Cursor style pass-through suffix completion (`imple` -> pill `implementation`,
    /// Tab appends only the suffix `"mentation"` with zero underline and zero `replacementRange`).
    Completion { suffix: String, full_word: String },
}

#[derive(Clone, Debug, Default)]
struct DirectEnglishState {
    word_buf: String,
    poisoned_token: bool,
    suggestion: Option<DirectEnglishSuggestion>,
    suppressed_word: Option<String>,
    ai_pred_pending: bool,
}

impl DirectEnglishState {
    fn clear_all(&mut self) {
        self.word_buf.clear();
        self.poisoned_token = false;
        self.suggestion = None;
        self.suppressed_word = None;
        self.ai_pred_pending = false;
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Ord, PartialOrd)]
pub(super) enum PrivacyMode {
    #[default]
    Normal,
    Private,
    Sensitive,
}

impl PrivacyMode {
    pub(super) fn from_content(purpose: u32, hints: u32) -> Self {
        if matches!(
            purpose,
            IBUS_INPUT_PURPOSE_PASSWORD | IBUS_INPUT_PURPOSE_PIN
        ) || hints & IBUS_INPUT_HINT_HIDDEN_TEXT != 0
        {
            Self::Sensitive
        } else if hints & IBUS_INPUT_HINT_PRIVATE != 0 {
            Self::Private
        } else {
            Self::Normal
        }
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct ContextState {
    composition_id: u64,
    os_scope: PrivacyMode,
    privacy: PrivacyMode,
    pub(super) block_host_text: bool,
    pub(super) privacy_generation: u64,
    pub(super) learning_revoked: crate::learning::Revocation,
    direct_mode: bool,
    client_app_id: String,
    direct_english: DirectEnglishState,
    pub(super) left_context: String,
    pub(super) right_context: String,
    deliveries: std::collections::VecDeque<(u64, Instant)>,
    last_conv_record: Option<LastConvRecord>,
    pending_retro_fix: Option<PendingRetroFix>,
    pub(super) zero_query_preds: Vec<String>,
    zero_query_view_id: u64,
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
    fn refresh_privacy(&mut self, manual: bool) -> bool {
        let settings = matches!(
            self.client_app_id.rsplit(':').next(),
            Some("kaeru-settings" | "kaeru-settings.exe" | "dev.yurulab.kaeru-settings")
        );
        let next = if manual || settings {
            self.os_scope.max(PrivacyMode::Private)
        } else {
            self.os_scope
        };
        if next == self.privacy {
            return false;
        }
        // Never carry a restored reading, selected text or a completion into Private.
        let typed = match &self.mode {
            ContextMode::Composing(c) => !c.temp_ascii && !c.buf.raw_ascii().is_empty(),
            ContextMode::Converting(c) => {
                !c.buf.raw_ascii().is_empty() && c.snapshot["detail"] != "temp_ascii_mixed"
            }
            ContextMode::Idle => false,
        };
        if !typed || self.privacy != PrivacyMode::Normal || next != PrivacyMode::Private {
            self.mode = ContextMode::Idle;
        }
        // Only a policy change revokes already delivered words. Ordinary focus
        // changes still invalidate all outstanding host edits and break the chain.
        self.learning_revoked
            .store(true, std::sync::atomic::Ordering::Release);
        self.learning_revoked = Default::default();
        self.privacy_generation = fresh();
        self.privacy = next;
        self.block_host_text = true;
        self.composition_id = fresh();
        self.discard_candidates();
        self.left_context.clear();
        self.right_context.clear();
        true
    }

    fn clear_transient(&mut self) {
        self.deliveries.clear();
        self.last_conv_record = None;
        self.pending_retro_fix = None;
        self.direct_english.clear_all();
        self.clear_zero_query();
    }

    fn discard_candidates(&mut self) {
        self.clear_transient();
        match &mut self.mode {
            ContextMode::Composing(comp) => {
                comp.prediction.step(Event::Clear, Instant::now());
            }
            ContextMode::Converting(conv) => {
                self.composition_id = self.composition_id.wrapping_add(1);
                self.mode = ContextMode::Composing(ComposingState {
                    buf: PreeditBuffer::from_kana(conv.buf.kana_prefix().to_owned()),
                    ..Default::default()
                });
            }
            ContextMode::Idle => {}
        }
    }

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
        if self.privacy != PrivacyMode::Normal {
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
    predictions: Predictions,
    demo_revision: Option<u64>,
    pub(super) config: crate::config::UserConfigHandle,
    stats: crate::stats::StatsTracker,
    last_ai_counted_rev: u64,
    pub(super) contexts: HashMap<String, ContextState>,
    pub(super) active_context: Option<String>,
    pub(super) confirm_delivery: bool,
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
        IBUS_KEY_HIRAGANA_KATAKANA | IBUS_KEY_HIRAGANA | IBUS_KEY_KATAKANA | IBUS_KEY_ROMAJI => {
            ImeKey::SwitchKanaMode
        }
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
    #[cfg(any(target_os = "linux", windows))]
    pub(super) fn editing(&self, id: &str) -> bool {
        self.contexts
            .get(id)
            .is_some_and(|ctx| !matches!(ctx.mode, ContextMode::Idle) || !ctx.deliveries.is_empty())
    }

    #[cfg(any(target_os = "linux", windows))]
    pub(crate) fn ready_for_update(&mut self) -> bool {
        !self.contexts.keys().any(|id| self.editing(id))
            && self.session.engine.learning.writes_drained()
            && self.stats.flush_if_dirty()
    }

    pub fn new(session: Session) -> Self {
        let test_cfg = crate::config::UserConfig {
            prediction_enabled: false,
            inline_prediction_enabled: false,
            zero_query_prediction_enabled: false,
            auto_ascii_enabled: false,
            candidate_cost_cutoff: 0,
            max_candidates: 64,
            ..crate::config::UserConfig::default()
        };
        Self {
            predictions: Predictions::new(&session),
            session,
            config: crate::config::UserConfigHandle::in_memory(test_cfg),
            stats: crate::stats::StatsTracker::in_memory(),
            demo_revision: None,
            last_ai_counted_rev: 0,
            contexts: HashMap::new(),
            active_context: None,
            confirm_delivery: false,
        }
    }

    pub fn new_with_user_config(
        mut session: Session,
        config: crate::config::UserConfigHandle,
    ) -> Self {
        let stats = if let Some(p) = config.path() {
            session
                .engine
                .configure_learning_storage(crate::learning::learning_path_for(p));
            crate::stats::StatsTracker::with_path(crate::stats::stats_path_for(p))
        } else {
            crate::stats::StatsTracker::in_memory()
        };
        session.engine.learning.bind_settings(config.generation);
        session.apply_user_config(config.get());
        Self {
            predictions: Predictions::new(&session),
            session,
            config,
            stats,
            demo_revision: None,
            last_ai_counted_rev: 0,
            contexts: HashMap::new(),
            active_context: None,
            confirm_delivery: false,
        }
    }

    fn discard_candidates(&mut self) {
        self.invalidate_views(false);
    }

    fn invalidate_views(&mut self, learning_stopped: bool) -> bool {
        self.cancel_prediction();
        self.session.cancel();
        let mut invalidated = true;
        for (id, ctx) in &mut self.contexts {
            // A failed save cannot undo a host edit. Keep its follow-up only if
            // the same rows, in the same order, are available without learning.
            if learning_stopped
                && self.active_context.as_ref() == Some(id)
                && ctx.privacy == PrivacyMode::Normal
                && matches!(ctx.mode, ContextMode::Idle)
                && !ctx.direct_mode
                && (ctx.zero_query_preds.is_empty()
                    || ctx.zero_query_preds
                        == self.session.zero_query_predictions(
                            &ctx.left_context,
                            false,
                            self.config.get().prediction_limit.clamp(1, 6),
                        ))
            {
                ctx.last_conv_record = None;
                ctx.pending_retro_fix = None;
                ctx.zero_query_ai_pending = false;
                invalidated = false;
                continue;
            }
            ctx.privacy_generation = fresh();
            ctx.discard_candidates();
        }
        invalidated
    }

    #[cfg(test)]
    pub(super) fn set_learning(&mut self, enabled: bool) {
        if enabled != self.session.engine.learning_enabled() {
            self.discard_candidates();
            self.session.engine.set_learning(enabled);
            self.session.sync_v2_learning();
        }
    }

    pub(super) fn reload_config_if_changed(&mut self) -> bool {
        let changed = self.config.reload_if_changed();
        if changed {
            let manual = self.config.get().private_enabled;
            for ctx in self.contexts.values_mut() {
                ctx.refresh_privacy(manual);
            }
        }
        let public = !self.config.get().private_enabled
            && self
                .active_context
                .as_ref()
                .and_then(|id| self.contexts.get(id))
                .is_none_or(|c| c.privacy == PrivacyMode::Normal);
        if public {
            self.stats.reload_if_changed();
        }
        let learning_changed = public && self.session.engine.reload_learning_if_changed();
        if changed {
            self.discard_candidates();
            self.session.engine.learning.bind_settings(self.config.generation);
            self.session.apply_user_config(self.config.get());
        } else if learning_changed {
            self.session.sync_v2_learning();
            return self.invalidate_views(!self.session.engine.learning_enabled());
        }
        changed
    }

    // The edit is provisional until the native adapter hands it to this host.
    pub(super) fn input_action(
        &mut self,
        id: &str,
        event: impl FnOnce(&mut Self) -> Result<IbusAction, String>,
    ) -> Result<IbusAction, String> {
        if self.sensitive(id) {
            return Ok(self.empty_action(id, false, None));
        }
        if !self.confirm_delivery {
            return event(self);
        }
        let ctx = self.contexts.entry(id.to_owned()).or_default();
        if ctx.deliveries.front().is_some_and(|(_, at)| at.elapsed() > std::time::Duration::from_secs(30)) {
            self.reset(id);
            return Err("Host edit timed out after 30 seconds. Check the input field before retrying.".into());
        }
        if ctx.deliveries.len() >= 16 {
            return Err("16 host edits are awaiting delivery. Let the application finish its pending edits before typing.".into());
        }
        let generation = ctx.privacy_generation;
        let mut deliveries = std::mem::take(&mut ctx.deliveries);
        if !deliveries.is_empty() {
            // Keep only delivery IDs in order. The previous edit no longer owns learning.
            self.session.finish_learning(false);
            self.session.clear_context();
            ctx.clear_transient();
            ctx.left_context.clear();
            ctx.right_context.clear();
        }
        self.session.stage_learning(ctx.learning_revoked.clone());
        let mut result = event(self);
        let ctx = self.contexts.get_mut(id).unwrap();
        if generation == ctx.privacy_generation {
            ctx.deliveries.append(&mut deliveries);
        }
        if let Ok(action) = &mut result {
            if action.commit_text.is_some() {
                let commit = fresh();
                action.commit_id = Some(commit);
                ctx.deliveries.push_back((commit, Instant::now()));
                return result;
            }
        }
        self.session.finish_learning(false);
        result
    }

    pub(super) fn validate_edit(&mut self, id: &str, generation: u64, commit: Option<u64>) -> bool {
        generation != 0
            && self.current_target(id)
            && !self.reload_config_if_changed()
            && self.contexts[id].privacy_generation == generation
            && commit.is_none_or(|requested| {
                self.contexts[id].deliveries.front().is_some_and(|&(current, created)| {
                    current == requested && created.elapsed() <= std::time::Duration::from_secs(30)
                })
            })
    }

    pub(super) fn applied(&mut self, id: &str, commit: u64, applied: bool, replacement_verified: bool) -> bool {
        if !self.current_target(id)
            || !self.contexts[id]
                .deliveries.front()
                .is_some_and(|&(current, _)| current == commit)
        {
            return false;
        }
        if self.reload_config_if_changed() {
            self.reset(id);
            self.session.finish_learning(false);
            return false;
        }
        let (_, created) = self
            .contexts
            .get_mut(id)
            .unwrap()
            .deliveries
            .pop_front()
            .unwrap();
        let accepted = applied && created.elapsed() <= std::time::Duration::from_secs(30);
        let public = self.contexts[id].privacy == PrivacyMode::Normal;
        let last = self.contexts[id].deliveries.is_empty();
        if last || !accepted {
            self.session.finish_learning(accepted && public);
        }
        if !accepted {
            self.reset(id);
        } else if public {
            self.record_commit_stats(id);
            if last { self.confirm_replacement(id, replacement_verified); }
        }
        accepted
    }

    // Only a readback performed by the native edit for this delivery ID is evidence.
    fn confirm_replacement(&mut self, id: &str, verified: bool) {
        let ctx = self.contexts.get_mut(id).unwrap();
        if !matches!(ctx.pending_retro_fix, Some(PendingRetroFix::AwaitingDelivery { .. })) {
            return;
        }
        if let Some(PendingRetroFix::AwaitingDelivery { reading, surface, at }) =
            ctx.pending_retro_fix.take()
        {
            if verified && at.elapsed() <= std::time::Duration::from_secs(30) {
                self.session.stage_learning(ctx.learning_revoked.clone());
                self.session.record_word(&reading, &surface);
                self.session.finish_learning(true);
                self.session.break_chain();
            }
        }
    }

    fn record_accepted_commit(
        &mut self,
        context_id: &str,
        text: &str,
        reading: Option<&str>,
        source: CommitSource<'_>,
    ) {
        if self.contexts[context_id].privacy != PrivacyMode::Normal {
            self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Idle;
            self.session.clear_context();
            return;
        }
        if !matches!(source, CommitSource::Conversion(_)) {
            if let Some(r) = reading {
                self.session.record_word(r, text);
            } else {
                self.session.break_chain();
            }
        }
        if !self.confirm_delivery {
            self.record_commit_stats(context_id);
        }
        self.update_retroactive_fix_state(context_id, text, reading, source);
        let ctx = self.contexts.get_mut(context_id).unwrap();
        ctx.clear_zero_query();
        ctx.append_context(text);
        ctx.mode = ContextMode::Idle;
    }

    fn commit_prediction(
        &mut self,
        context_id: &str,
        reading: Option<&str>,
        text: String,
        prediction: Option<&Prediction>,
        next: AfterCommit,
    ) -> IbusAction {
        let ctx = &self.contexts[context_id];
        let verified = reading
            .filter(|_| ctx.privacy == PrivacyMode::Normal)
            .filter(|_| prediction.is_none_or(|p| p.can_learn(&text)))
            .and_then(|r| self.session.prediction_reading(r, &text));
        let source = prediction.map_or(CommitSource::Other, CommitSource::Prediction);
        self.record_accepted_commit(context_id, &text, verified.as_deref(), source);
        self.finish_commit(context_id, text, next)
    }

    fn accept_prediction(
        &mut self,
        context_id: &str,
        mut comp: ComposingState,
        idx: usize,
        next: AfterCommit,
    ) -> Result<IbusAction, String> {
        let Some(text) = Self::selected_pred_preview(&comp, idx) else {
            return Ok(self.empty_action(context_id, false, None));
        };
        self.invalidate(context_id, Event::Commit);
        let reading = (!comp.temp_ascii || comp.temp_ascii_mixed_mode).then(|| comp.buf.finish());
        Ok(self.commit_prediction(
            context_id,
            reading.as_deref(),
            text,
            Some(&comp.prediction),
            next,
        ))
    }

    fn accept_zero_query(&mut self, context_id: &str, idx: usize) -> IbusAction {
        let Some(text) = self.contexts[context_id].zero_query_preds.get(idx).cloned() else {
            return self.empty_action(context_id, false, None);
        };
        self.commit_prediction(context_id, Some(""), text, None, AfterCommit::Idle)
    }

    fn record_commit_stats(&mut self, context_id: &str) {
        let ctx = &self.contexts[context_id];
        if ctx.privacy == PrivacyMode::Normal {
            self.stats.record_commit();
            self.stats.flush_if_dirty();
        }
    }

    /// Keep at most the last adjacent pair. Only the explicit shortcut may
    /// run a second inference, so normal commits never wait for it.
    fn update_retroactive_fix_state(
        &mut self,
        context_id: &str,
        text: &str,
        reading: Option<&str>,
        source: CommitSource<'_>,
    ) {
        let ctx = self.contexts.get_mut(context_id).unwrap();
        ctx.pending_retro_fix = None;
        let previous = ctx.last_conv_record.take();
        if ctx.privacy != PrivacyMode::Normal
            || !self.session.is_v2()
            || !self.config.get().ai_rerank_enabled
            || text.trim().is_empty()
        {
            return;
        }
        ctx.pending_retro_fix = previous
            .filter(|prev| ctx.left_context.ends_with(&prev.committed))
            .map(|previous| PendingRetroFix::Review {
                previous,
                right_context: text.to_owned(),
            });

        let Some(reading) = reading else { return };
        if self
            .session
            .engine
            .dictionary()
            .registered_prefix(reading)
            .any(|(r, s)| s == text && r == reading)
        {
            return;
        }
        let alternatives: Vec<String> = match source {
            CommitSource::Conversion(conv) => conv.snapshot["candidates"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| c["text"].as_str())
                .filter(|t| *t != text && self.session.can_learn_choice(t))
                .take(10)
                .map(str::to_owned)
                .collect(),
            CommitSource::Prediction(prediction) => prediction
                .words()
                .iter()
                .filter(|w| *w != text && prediction.can_learn(w))
                .take(10)
                .cloned()
                .collect(),
            CommitSource::Other => return,
        };
        if !alternatives.is_empty() {
            ctx.last_conv_record = Some(LastConvRecord {
                before_context: ctx.left_context.clone(),
                reading: reading.to_owned(),
                committed: text.to_owned(),
                alternatives,
                at: Instant::now(),
            });
        }
    }

    fn apply_pending_retro_fix(&mut self, context_id: &str) -> Option<IbusAction> {
        let (previous, right_context, combined_old) = {
            let ctx = self.contexts.get_mut(context_id)?;
            let PendingRetroFix::Review {
                previous,
                right_context,
            } = ctx.pending_retro_fix.take()?
            else {
                return None;
            };
            let combined_old = format!("{}{right_context}", previous.committed);
            if ctx.privacy != PrivacyMode::Normal
                || ctx.block_host_text
                || !self.config.get().ai_rerank_enabled
                || previous.at.elapsed() > std::time::Duration::from_secs(30)
                || !ctx.left_context.ends_with(&combined_old)
            {
                return None;
            }
            (previous, right_context, combined_old)
        };
        // A completion with a longer reading is not a homophone.
        let alternatives: Vec<_> = previous
            .alternatives
            .into_iter()
            .filter(|alt| {
                self.session
                    .prediction_reading(&previous.reading, alt)
                    .as_deref()
                    == Some(&previous.reading)
            })
            .collect();
        if alternatives.is_empty() {
            return None;
        }
        self.cancel_prediction();
        let fix = self.session.check_retroactive_fix_v2(
            &previous.before_context,
            &previous.reading,
            &previous.committed,
            &alternatives,
            &right_context,
        )?;
        let replacement = format!("{}{right_context}", fix.new_surface);
        // A native client can decline a guarded replacement. Require a readback tied to its delivery ID.
        if let Some(ctx) = self.contexts.get_mut(context_id) {
            ctx.clear_transient();
        }
        self.session.clear_context();
        if self.session.engine.learning_enabled() {
            if let Some(ctx) = self.contexts.get_mut(context_id) {
                ctx.pending_retro_fix = Some(PendingRetroFix::AwaitingDelivery {
                    reading: fix.reading,
                    surface: fix.new_surface,
                    at: Instant::now(),
                });
            }
        }
        let mut act = self.empty_action(context_id, true, Some(replacement));
        act.delete_surrounding_chars = combined_old.chars().count();
        act.delete_expected_text = Some(combined_old);
        act.dismiss_ui = true;
        Some(act)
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
        let word = comp.prediction.words().get(idx)?;
        if comp.completing_ascii_word() {
            Some(format!(
                "{}{}",
                comp.buf.ascii_prefix_before_current_word(),
                word
            ))
        } else {
            Some(word.clone())
        }
    }

    fn cancel_prediction(&mut self) {
        self.predictions.cancel();
        if self.demo_revision.take().is_some() {
            self.session.engine.cancel_current();
        }
    }

    fn take_full(&self, comp: &ComposingState) -> Option<crate::interaction::Prepared> {
        let job = comp.prediction.conversion_job(Instant::now())?;
        if comp.buf.clone().finish() != comp.prediction.reading()
            || !comp
                .buf
                .pending_ascii_tail(!comp.buf.kana_prefix().is_empty())
                .is_empty()
        {
            return None;
        }
        self.predictions.take_full(job)
    }

    fn invalidate(&mut self, id: &str, event: Event) {
        if let Some(ContextState {
            mode: ContextMode::Composing(comp),
            ..
        }) = self.contexts.get_mut(id)
        {
            comp.prediction.step(event, Instant::now());
            if self.active_context.as_deref() == Some(id) {
                self.cancel_prediction();
            }
        }
    }

    fn english_words(&mut self, context_id: &str, comp: &mut ComposingState) -> Vec<String> {
        let ctx = &self.contexts[context_id];
        let cfg = self.config.get();
        let left_context = ctx.left_context.clone();
        let private = ctx.privacy == PrivacyMode::Private;
        let full_text = comp.buf.display_text();
        let cursor_pos = comp.buf.cursor_char_pos();
        let full_char_len = full_text.chars().count();
        let before_cursor: String = full_text.chars().take(cursor_pos).collect();
        let cur_token = before_cursor
            .rsplit(|c: char| c.is_whitespace())
            .next()
            .unwrap_or("");
        if kaeru_engine::is_url_or_path_token(cur_token) {
            return vec![];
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
                return preds;
            }
        }
        if cfg
            .user_dictionary
            .iter()
            .any(|e| e.surface.is_ascii() && e.surface.eq_ignore_ascii_case(&full_text))
        {
            return vec![];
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
            );
            mixed.retain(|c| c != &full_text);
            if !mixed.is_empty() {
                comp.temp_ascii_mixed_mode = true;
                return mixed;
            }
        }

        vec![]
    }

    fn edit(&mut self, context_id: &str, comp: &mut ComposingState, append: bool) {
        self.cancel_prediction();
        self.session.cancel();
        comp.temp_ascii_mixed_mode = false;
        let cfg = self.config.get();
        let ctx = &self.contexts[context_id];
        let v2 = self.session.is_v2();
        let live = v2 && cfg.live_conversion_enabled && !comp.temp_ascii;
        if ctx.privacy != PrivacyMode::Normal
            || !(live || cfg.prediction_enabled || cfg.inline_prediction_enabled)
        {
            comp.prediction.step(Event::Clear, Instant::now());
            return;
        }
        if comp.temp_ascii {
            let words = self.english_words(context_id, comp);
            comp.prediction.step(
                Event::Edit {
                    reading: comp.buf.display_text(),
                    words,
                    priors: Vec::new(),
                    request: None,
                    delay_ms: 0,
                    append: false,
                    complete: true,
                },
                Instant::now(),
            );
            return;
        }
        let kana = comp.lookup_reading(v2);
        let private = ctx.privacy == PrivacyMode::Private;
        let len = kana.chars().count();
        let ai = cfg.ai_rerank_enabled && !private;
        let mut words = vec![];
        let mut priors = Vec::new();
        let request = if len == 0 {
            None
        } else if live {
            (ai && LIVE_READING_LEN.contains(&len)).then_some(Kind::Live)
        } else {
            if !v2 && cfg.prediction_enabled {
                let req = Request {
                    reading: kana.clone(),
                    context: ctx.combined_context(),
                    kind: InputKind::Normal,
                    private,
                };
                if let Ok(snap) = self.session.submit_unified(req, true, false) {
                    words = Self::extract_snapshot_candidates(&snap);
                }
            }
            if words.is_empty() {
                (words, priors) = self.session.predict(
                    &kana,
                    &ctx.left_context,
                    private,
                    cfg.prediction_limit,
                );
            }
            if !cfg.prediction_enabled {
                None
            } else if v2
                && ai
                && ((2..=256).contains(&len)
                    || (len == 1 && !words.is_empty() && !ctx.left_context.is_empty()))
            {
                Some(Kind::Normal)
            } else if !v2 && ai && cfg.prediction_ai_rerank && words.len() >= 2 {
                Some(Kind::Rerank)
            } else {
                (!words.is_empty()).then_some(Kind::Local)
            }
        };
        // Normal Space can consume a trailing ん while live display must keep the editable n.
        let finish_n = v2 && !live && !comp.buf.kana_prefix().is_empty();
        let complete = comp.buf.pending_ascii_tail(finish_n).is_empty();
        comp.prediction.step(
            Event::Edit {
                reading: kana,
                words,
                priors,
                request,
                delay_ms: cfg.prediction_debounce_ms,
                append,
                complete,
            },
            Instant::now(),
        );
        self.launch(context_id, comp);
    }

    fn launch(&mut self, id: &str, comp: &ComposingState) {
        let Some(job) = comp.prediction.job() else {
            return;
        };
        let context = self.contexts[id].combined_context();
        let reading = comp.prediction.reading();
        let words = comp.prediction.words();
        if job.kind == Kind::Rerank {
            self.demo_revision = self
                .session
                .start_prediction_rerank(reading, &context, false, words);
            return;
        }
        let tail = comp
            .buf
            .pending_ascii_tail(!comp.buf.kana_prefix().is_empty());
        let raw = comp.buf.raw_ascii();
        self.predictions.start(
            job,
            self.session.conversion_task(
                reading.to_owned(),
                raw.strip_suffix(tail.as_str()).unwrap_or(raw).to_owned(),
                context,
                self.config.snapshot(),
                (words.to_vec(), comp.prediction.priors().to_vec()),
            ),
        );
    }

    pub fn timer_failed(&mut self, context_id: &str, id: u64) -> Result<IbusAction, String> {
        self.handle_poll(context_id, Some(id), true)
    }

    fn poll_composition(&mut self, context_id: &str, id: u64, failed: bool) -> IbusAction {
        let Some(ctx) = self.contexts.get(context_id) else {
            return self.empty_action(context_id, false, None);
        };
        let ContextMode::Composing(comp) = &ctx.mode else {
            return self.empty_action(context_id, false, None);
        };
        if self.active_context.as_deref() != Some(context_id)
            || comp.prediction.poll_id() != Some(id)
        {
            return self.empty_action(context_id, false, None);
        }
        let comp_id = ctx.composition_id;
        let mut comp = comp.clone();
        let previous = comp.prediction.job();
        let already_visible = comp.prediction.popup();
        let now = Instant::now();
        let event = if failed {
            Event::TimerFailed(id)
        } else {
            let result = comp.prediction.collectable_job(now).and_then(|job| {
                if job.kind != Kind::Rerank {
                    return self.predictions.result(job);
                }
                match self
                    .demo_revision
                    .and_then(|rev| self.session.engine.poll(rev))
                {
                    Some(snap) if snap.detail == "reranking_pending" => None,
                    Some(snap) => {
                        if snap.phase == "reranked" {
                            self.stats.record_ai_rerank(snap.total_us, false);
                            self.stats.flush_if_dirty();
                        }
                        Some(
                            snap.candidates
                                .into_iter()
                                .map(|c| c.text)
                                .collect::<Vec<_>>()
                                .into(),
                        )
                    }
                    None => Some(Default::default()),
                }
            });
            let complete = comp
                .buf
                .pending_ascii_tail(!comp.buf.kana_prefix().is_empty())
                .is_empty()
                && comp.buf.clone().finish() == comp.prediction.reading();
            Event::Poll {
                id,
                result,
                complete,
            }
        };
        comp.prediction.step(event, now);
        if previous != comp.prediction.job() {
            self.cancel_prediction();
            self.launch(context_id, &comp);
        }
        let action = if !already_visible && comp.prediction.popup() {
            Self::build_composing_action(context_id, comp_id, &comp, None, self.config.get())
        } else if let Some(poll_id) = comp.prediction.poll_id() {
            let mut action = self.empty_action(context_id, false, None);
            action.poll_id = Some(poll_id);
            action.poll_after_ms = comp.prediction.delay(Instant::now());
            action
        } else {
            Self::build_composing_action(context_id, comp_id, &comp, None, self.config.get())
        };
        self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Composing(comp);
        action
    }

    fn select_prediction(&mut self, id: &str, event: Event) -> Result<IbusAction, String> {
        let ctx = self.contexts.get_mut(id).unwrap();
        let ContextMode::Composing(comp) = &mut ctx.mode else {
            unreachable!()
        };
        if matches!(event, Event::Transform(..)) {
            comp.temp_ascii_mixed_mode = false;
        }
        comp.prediction.step(event, Instant::now());
        let cancel = comp.prediction.job().is_none();
        let action =
            Self::build_composing_action(id, ctx.composition_id, comp, None, self.config.get());
        if cancel {
            self.cancel_prediction();
        }
        Ok(action)
    }

    fn ensure_active_context(&mut self, context_id: &str) {
        if self.active_context.as_deref() != Some(context_id) {
            if let Some(prev_id) = self.active_context.clone() {
                self.cancel_prediction();
                self.session.cancel();
                self.session.clear_context();
                if let Some(prev) = self.contexts.get_mut(&prev_id) {
                    prev.privacy_generation = fresh();
                    prev.discard_candidates();
                    prev.left_context.clear();
                    prev.right_context.clear();
                    if prev.privacy != PrivacyMode::Normal
                        || matches!(&prev.mode, ContextMode::Composing(c) if c.buf.raw_ascii().is_empty())
                    {
                        prev.mode = ContextMode::Idle;
                    }
                }
            }
            self.active_context = Some(context_id.to_string());
        }
        let ctx = self.contexts.entry(context_id.to_string()).or_default();
        if ctx.privacy_generation == 0 {
            ctx.privacy_generation = fresh();
        }
        if ctx.refresh_privacy(self.config.get().private_enabled) {
            self.field_privacy_changed(context_id);
        }
    }

    fn field_privacy_changed(&mut self, id: &str) {
        if self.session.engine.learning.suppress_revoked() {
            self.discard_candidates();
            self.session.sync_v2_learning();
        } else if self.active_context.as_deref() == Some(id) {
            self.cancel_prediction();
            self.session.cancel();
            self.session.clear_context();
        }
    }

    // The frontend may have removed its timer before asking whether we consume the key.
    fn keep_action(&self, id: &str) -> IbusAction {
        if self.active_context.as_deref() == Some(id) {
            let ctx = &self.contexts[id];
            if let ContextMode::Composing(comp) = &ctx.mode {
                let mut action = Self::build_composing_action(
                    id,
                    ctx.composition_id,
                    comp,
                    None,
                    self.config.get(),
                );
                action.handled = false;
                return action;
            }
        }
        self.empty_action(id, false, None)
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
                        has_predictions: !comp.prediction.words().is_empty(),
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
            commit_id: None,
            context_id: context_id.to_string(),
            composition_id: comp_id,
            handled,
            dismiss_ui: false,
            delete_surrounding_chars: 0,
            delete_expected_text: None,
            commit_text,
            preedit: PreeditView::default(),
            lookup: LookupView::default(),
            poll_id: None,
            poll_after_ms: None,
            state,
        }
    }

    fn build_zero_query_action(&self, context_id: &str, commit_text: Option<String>) -> IbusAction {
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
                commit_id: None,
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
                poll_id: None,
                poll_after_ms,
                state: InputStateSync {
                    mode: InputModeKind::ZeroQuery { expanded: false },
                    direct_mode: ctx.direct_mode,
                },
            };
        }
        if !ctx.zero_query_expanded {
            return IbusAction {
                commit_id: None,
                context_id: context_id.to_string(),
                composition_id: ctx.composition_id,
                handled: true,
                dismiss_ui: false,
                delete_surrounding_chars: 0,
                delete_expected_text: None,
                commit_text,
                preedit: PreeditView::default(),
                lookup: LookupView {
                    candidate_id: Some(ctx.zero_query_view_id),
                    visible: true,
                    page_size: 1,
                    cursor_pos: 0,
                    cursor_visible: true,
                    compact_chip: true,
                    candidates: vec![top],
                    annotations: vec!["Tab".to_string()],
                    tabs: Vec::new(),
                    active_tab: 0,
                    phase: "zero_query".to_string(),
                    detail: "zero_query".to_string(),
                },
                poll_id: None,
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
            commit_id: None,
            context_id: context_id.to_string(),
            composition_id: ctx.composition_id,
            handled: true,
            dismiss_ui: false,
            delete_surrounding_chars: 0,
            delete_expected_text: None,
            commit_text,
            preedit: PreeditView::default(),
            lookup: LookupView {
                candidate_id: Some(ctx.zero_query_view_id),
                visible: true,
                page_size: PAGE_SIZE as u32,
                cursor_pos: sel_idx as u32,
                cursor_visible: true,
                compact_chip: false,
                candidates: ctx.zero_query_preds.clone(),
                annotations,
                tabs: Vec::new(),
                active_tab: 0,
                phase: "zero_query".to_string(),
                detail: "zero_query_expanded".to_string(),
            },
            poll_id: None,
            poll_after_ms,
            state: InputStateSync {
                mode: InputModeKind::ZeroQuery { expanded: true },
                direct_mode: ctx.direct_mode,
            },
        }
    }

    fn finish_commit_to_idle(&mut self, context_id: &str, committed: String) -> IbusAction {
        let cfg = self.config.snapshot();
        let eligible = cfg.inline_prediction_enabled
            && cfg.zero_query_prediction_enabled
            && !self.inline_assist_suppressed(context_id, &cfg)
            && !kaeru_engine::should_break_chain(&committed)
            && self
                .contexts
                .get(context_id)
                .is_some_and(|c| c.privacy == PrivacyMode::Normal && !c.direct_mode);
        if !eligible {
            if let Some(ctx) = self.contexts.get_mut(context_id) {
                ctx.clear_zero_query();
            }
            return self.empty_action(context_id, true, Some(committed));
        }
        let (left_ctx, private) = {
            let ctx = self.contexts.get(context_id).unwrap();
            (
                ctx.left_context.clone(),
                ctx.privacy == PrivacyMode::Private,
            )
        };
        let limit = cfg.prediction_limit.clamp(1, 6);
        let preds = self
            .session
            .zero_query_predictions(&left_ctx, private, limit);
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
            ctx.zero_query_view_id = fresh();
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

    fn converting_raw_entries(conv: &ConvertingState) -> Vec<(&str, &str)> {
        let detail = conv.snapshot["detail"].as_str().unwrap_or("");
        let focused_seg = conv.snapshot["focused_segment"].as_u64().unwrap_or(0) as usize;
        if detail == "segment_editing" {
            if let Some(seg_cands) = conv.snapshot["segments"]
                .as_array()
                .and_then(|segs| segs.get(focused_seg))
                .and_then(|s| s["candidates"].as_array())
                .filter(|c| !c.is_empty())
            {
                let mut items = Vec::with_capacity(seg_cands.len().min(64));
                for c in seg_cands.iter().take(64) {
                    if let Some(t) = c["text"].as_str() {
                        items.push((t, c["source"].as_str().unwrap_or("")));
                    }
                }
                return items;
            }
        }
        let arr = conv.snapshot["candidates"].as_array();
        let mut items = Vec::with_capacity(arr.map_or(0, |a| a.len()));
        if let Some(arr) = arr {
            for c in arr {
                if let Some(t) = c["text"].as_str() {
                    items.push((t, c["source"].as_str().unwrap_or("")));
                }
            }
        }
        items
    }

    fn converting_tab_projection(
        conv: &ConvertingState,
    ) -> (Vec<TabSlice>, usize, Vec<String>, usize, usize) {
        let raw = Self::converting_raw_entries(conv);
        let tabs = build_candidate_tabs(raw.iter().copied());
        if tabs.is_empty() {
            return (Vec::new(), 0, Vec::new(), 0, 0);
        }
        let active_tab_idx = tabs
            .iter()
            .position(|t| t.tab == conv.cursor.tab())
            .unwrap_or(0);
        let active = &tabs[active_tab_idx];
        let candidates: Vec<String> = active
            .raw_indices
            .iter()
            .filter_map(|&idx| raw.get(idx).map(|(t, _)| (*t).to_string()))
            .collect();
        let tab_selected = conv
            .cursor
            .selected()
            .min(candidates.len().saturating_sub(1));
        let raw_selected = active
            .raw_indices
            .get(tab_selected)
            .copied()
            .unwrap_or(0);
        (tabs, active_tab_idx, candidates, tab_selected, raw_selected)
    }

    fn converting_candidate_count(conv: &ConvertingState) -> usize {
        Self::converting_raw_entries(conv).len()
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
            .unwrap_or(conv.buf.kana_prefix())
            .to_string()
    }

    fn build_converting_action(
        context_id: &str,
        composition_id: u64,
        conv: &ConvertingState,
        commit_text: Option<String>,
    ) -> IbusAction {
        let (tabs, active_tab_idx, candidates, tab_selected, raw_selected) =
            Self::converting_tab_projection(conv);
        let selected_surface = candidates.get(tab_selected).cloned();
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
            .get(raw_selected)
            .and_then(|v| v.as_array());
        let segs = selected_segments.or_else(|| conv.snapshot["segments"].as_array());

        let mut spans = Vec::new();
        let mut cursor_chars = 0u32;
        if let Some(seg_arr) = segs.filter(|a| a.len() > 1 || detail == "segment_editing") {
            let selected_seg_texts = conv.snapshot["candidate_segment_texts"]
                .as_array()
                .and_then(|arr| arr.get(raw_selected))
                .and_then(|v| v.as_array());
            let mut cursor_set = false;
            for (i, seg) in seg_arr.iter().enumerate() {
                let text = if i == focused_seg && detail == "segment_editing" {
                    selected_surface
                        .clone()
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
                if let Some(ref target_sentence) = selected_surface {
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
            let surface = selected_surface.unwrap_or_else(|| conv.buf.kana_prefix().to_owned());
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
            commit_id: None,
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
            lookup: {
                let visible = conv.cursor.is_visible() && !candidates.is_empty();
                let show_tabs = visible && tabs.len() > 1;
                LookupView {
                    candidate_id: visible.then_some(conv.view_id),
                    visible,
                    page_size: if visible {
                        conv.cursor.page_size() as u32
                    } else {
                        0
                    },
                    cursor_pos: tab_selected as u32,
                    cursor_visible: true,
                    compact_chip: false,
                    candidates,
                    annotations: Vec::new(),
                    tabs: if show_tabs {
                        tabs.iter().map(|t| t.tab.label().to_string()).collect()
                    } else {
                        Vec::new()
                    },
                    active_tab: if show_tabs { active_tab_idx } else { 0 },
                    phase,
                    detail,
                }
            },
            poll_id: None,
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
        let showing_raw =
            comp.prediction.selected().is_none() && comp.prediction.prefix().is_none();
        let user_text = comp
            .prediction
            .selected()
            .and_then(|idx| Self::selected_pred_preview(comp, idx))
            .or_else(|| {
                let live = comp.prediction.prefix()?;
                // Render from the buffer, including a pending n and text after the cursor.
                compose_sticky_live_preview(
                    &live.reading,
                    &live.text,
                    &comp.buf.display_text(),
                    comp.prediction.reading(),
                    "",
                )
            })
            .unwrap_or_else(|| comp.buf.display_text());
        let user_len = user_text.chars().count() as u32;
        let cursor_chars = if showing_raw {
            (comp.buf.cursor_char_pos() as u32).min(user_len)
        } else {
            user_len
        };
        let has_preds = !comp.prediction.words().is_empty();
        let cur_word = comp.buf.current_ascii_word_before_cursor();
        let top_compare = if comp.completing_ascii_word() {
            cur_word
        } else {
            user_text.as_str()
        };
        let top_pred = comp
            .prediction
            .words()
            .first()
            .filter(|p| p.as_str() != top_compare);
        let poll_after_ms = comp.prediction.delay(Instant::now());
        let mut preedit_text = user_text.clone();
        let mut preedit_spans = if user_text.is_empty() {
            Vec::new()
        } else {
            vec![PreeditSpan {
                text: user_text.clone(),
                focused: false,
                ghost: false,
                no_underline: false,
            }]
        };
        let mut lookup = LookupView::default();

        let in_live_mode = cfg.live_conversion_enabled && !comp.temp_ascii;
        let show_inline_chip_or_ghost = comp.prediction.selected().is_none()
            && !in_live_mode
            && cfg.inline_prediction_enabled
            && (!cfg.prediction_enabled || comp.temp_ascii_mixed_mode);
        let allow_multi_popup = comp.prediction.popup();
        if show_inline_chip_or_ghost {
            if let Some(top) = top_pred {
                let ghost_suffix =
                    if cfg.inline_prediction_style == "ghost" && cursor_chars == user_len {
                        if top_compare.is_empty() {
                            None
                        } else {
                            top.strip_prefix(top_compare).filter(|s| !s.is_empty())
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
                        candidate_id: Some(comp.prediction.view_id()),
                        visible: true,
                        page_size: 1,
                        cursor_pos: 0,
                        cursor_visible: true,
                        compact_chip: true,
                        candidates: vec![top.clone()],
                        annotations: vec!["Tab".to_string()],
                        tabs: Vec::new(),
                        active_tab: 0,
                        phase: "prediction".to_string(),
                        detail: "prediction_chip".to_string(),
                    };
                }
            }
        } else if allow_multi_popup && has_preds {
            lookup = LookupView {
                candidate_id: Some(comp.prediction.view_id()),
                visible: true,
                page_size: PAGE_SIZE as u32,
                cursor_pos: comp.prediction.selected().unwrap_or(0) as u32,
                cursor_visible: comp.prediction.selected().is_some(),
                compact_chip: false,
                candidates: comp.prediction.words().to_vec(),
                annotations: Vec::new(),
                tabs: Vec::new(),
                active_tab: 0,
                phase: if comp.prediction.prefix().is_some() {
                    "live_conversion".to_string()
                } else {
                    "prediction".to_string()
                },
                detail: if comp.prediction.prefix().is_some() {
                    "live_conversion".to_string()
                } else {
                    "prediction".to_string()
                },
            };
        } else if comp.prediction.prefix().is_some() {
            lookup.phase = "live_conversion".to_string();
            lookup.detail = "live_conversion".to_string();
        }

        IbusAction {
            commit_id: None,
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
            poll_id: comp.prediction.poll_id(),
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
        let old = &self.contexts[context_id].client_app_id;
        if !old.is_empty() && old != app_id.trim() {
            self.reset(context_id);
        }
        let ctx = self.contexts.get_mut(context_id).unwrap();
        ctx.client_app_id = app_id.trim().to_string();
        if ctx.refresh_privacy(self.config.get().private_enabled) {
            self.field_privacy_changed(context_id);
        }
    }

    fn inline_assist_suppressed(&self, context_id: &str, cfg: &crate::config::UserConfig) -> bool {
        self.contexts
            .get(context_id)
            .is_some_and(|c| cfg.is_inline_prediction_excluded(&c.client_app_id))
    }

    pub(super) fn sensitive(&self, id: &str) -> bool {
        self.contexts
            .get(id)
            .is_some_and(|ctx| ctx.privacy == PrivacyMode::Sensitive)
    }

    pub(super) fn current_target(&self, id: &str) -> bool {
        self.active_context.as_deref() == Some(id) && !self.sensitive(id)
    }

    pub(super) fn allows_host_text(&self, id: &str) -> bool {
        self.active_context.as_deref() == Some(id)
            && self
                .contexts
                .get(id)
                .is_some_and(|ctx| !ctx.block_host_text && ctx.privacy == PrivacyMode::Normal)
    }

    pub fn focus_in(&mut self, context_id: &str) -> IbusAction {
        self.ensure_active_context(context_id);
        if self.sensitive(context_id) {
            return self.empty_action(context_id, false, None);
        }
        self.reload_config_if_changed();
        let cfg = self.config.snapshot();
        let expired = self.contexts.get(context_id).is_some_and(|c| {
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
            ContextMode::Composing(comp) => {
                Self::build_composing_action(context_id, ctx.composition_id, comp, None, &cfg)
            }
            ContextMode::Converting(conv) => {
                Self::build_converting_action(context_id, ctx.composition_id, conv, None)
            }
        }
    }

    pub fn focus_out(&mut self, context_id: &str) -> IbusAction {
        let mut act = self.reset(context_id);
        if self
            .contexts
            .get(context_id)
            .is_some_and(|c| c.privacy == PrivacyMode::Normal)
        {
            self.stats.flush_if_dirty();
        }
        if self.active_context.as_deref() == Some(context_id) {
            self.active_context = None;
        }
        act.dismiss_ui = true;
        act
    }

    pub fn reset(&mut self, context_id: &str) -> IbusAction {
        self.invalidate(context_id, Event::End);
        if self.active_context.as_deref() == Some(context_id) {
            self.session.cancel();
            self.session.clear_context();
        }
        if let Some(ctx) = self.contexts.get_mut(context_id) {
            ctx.privacy_generation = fresh();
            ctx.composition_id = ctx.composition_id.wrapping_add(1);
            ctx.mode = ContextMode::Idle;
            ctx.clear_transient();
            ctx.left_context.clear();
            ctx.right_context.clear();
        }
        self.empty_action(context_id, true, None)
    }

    /// Sync surrounding text while `Idle`. Returns `true` if active zero-query predictions were
    /// dismissed because the caret moved away from the post-commit anchor.
    pub fn set_surrounding_text(&mut self, context_id: &str, text: &str, cursor_pos: u32) -> bool {
        // Do NOT call ensure_active_context here: a background window's surrounding-text update
        // must never steal active focus or cancel another window's active conversion!
        if !self.current_target(context_id) {
            return false;
        }
        self.reload_config_if_changed();
        if !self.allows_host_text(context_id) {
            return false;
        }
        let ctx = self.contexts.get_mut(context_id).unwrap();
        // Only sync surrounding text while Idle and not mid-word in Direct English mode
        // (avoids duplicating an in-progress English word like `hum` into `left_context`).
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
        if !ctx.deliveries.is_empty() {
            return false;
        }
        let had_visible = !ctx.zero_query_preds.is_empty();
        if had_visible || ctx.zero_query_ai_pending {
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
            if matches_anchor && new_right == ctx.right_context {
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
        }
        if new_left != ctx.left_context || new_right != ctx.right_context {
            ctx.clear_transient();
            if self.active_context.as_deref() == Some(context_id) {
                self.session.clear_context();
            }
            ctx.left_context = new_left;
            ctx.right_context = new_right;
        }
        had_visible
    }

    pub fn set_content_type(&mut self, context_id: &str, purpose: u32, hints: u32) -> IbusAction {
        self.set_os_scope(context_id, PrivacyMode::from_content(purpose, hints))
    }

    pub(super) fn set_os_scope(&mut self, context_id: &str, scope: PrivacyMode) -> IbusAction {
        let ctx = self.contexts.entry(context_id.to_owned()).or_default();
        ctx.os_scope = scope;
        if ctx.refresh_privacy(self.config.get().private_enabled) {
            self.field_privacy_changed(context_id);
        }
        if self.active_context.as_deref() != Some(context_id) {
            return self.empty_action(context_id, false, None);
        }
        if !self.sensitive(context_id) {
            self.reload_config_if_changed();
        }
        let ctx = &self.contexts[context_id];
        if let ContextMode::Composing(comp) = &ctx.mode {
            return Self::build_composing_action(
                context_id,
                ctx.composition_id,
                comp,
                None,
                self.config.get(),
            );
        }
        self.empty_action(context_id, true, None)
    }

    pub fn poll(&mut self, context_id: &str, poll_id: Option<u64>) -> Result<IbusAction, String> {
        self.handle_poll(context_id, poll_id, false)
    }

    fn handle_poll(
        &mut self,
        context_id: &str,
        poll_id: Option<u64>,
        failed: bool,
    ) -> Result<IbusAction, String> {
        if !self.current_target(context_id) {
            return Ok(self.empty_action(context_id, false, None));
        }
        if self.reload_config_if_changed() {
            // Timers only repaint handled actions. Withdraw the obsolete view.
            let mut current = self.keep_action(context_id);
            current.handled = true;
            return Ok(current);
        }
        if let Some(id) = poll_id {
            return Ok(self.poll_composition(context_id, id, failed));
        }
        let cfg = self.config.get();
        let Some(ctx) = self.contexts.get_mut(context_id) else {
            return Ok(self.empty_action(context_id, false, None));
        };
        let comp_id = ctx.composition_id;
        let left_context = ctx.left_context.clone();
        let private = ctx.privacy == PrivacyMode::Private;
        match &mut ctx.mode {
            ContextMode::Converting(conv) => {
                if conv.navigating {
                    return Ok(Self::build_converting_action(
                        context_id, comp_id, conv, None,
                    ));
                }
                let latest = self.session.poll(conv.revision)?;
                if !private && conv.revision != self.last_ai_counted_rev {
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
                conv.view_id = fresh();
                conv.snapshot = latest;
                let (tabs, active_tab_idx, candidates, _, _) =
                    Self::converting_tab_projection(conv);
                let tab_still_available = tabs
                    .get(active_tab_idx)
                    .is_some_and(|t| t.tab == conv.cursor.tab());
                conv.cursor.step(LookupEvent::PollRefreshed {
                    total: candidates.len(),
                    tab_still_available,
                });
                Ok(Self::build_converting_action(
                    context_id, comp_id, conv, None,
                ))
            }
            ContextMode::Composing(_) => Ok(self.empty_action(context_id, false, None)),
            ContextMode::Idle => {
                // 1. Debounced Kaeru v2 neural English contextual completion (`I am not huma` -> `human`,
                //    `Please let me kn` -> `know`, `git com` -> `commit`) when typing pauses briefly.
                if ctx.direct_mode && ctx.direct_english.ai_pred_pending {
                    ctx.direct_english.ai_pred_pending = false;
                    let word = ctx.direct_english.word_buf.clone();
                    let suppressed = ctx.direct_english.suppressed_word.clone();
                    let cur_sugg = ctx.direct_english.suggestion.clone();
                    if !private
                        && cfg.ai_rerank_enabled
                        && cfg.inline_prediction_enabled
                        && !word.is_empty()
                        && suppressed.as_deref() != Some(word.as_str())
                    {
                        let user_dict = cfg.user_dictionary.clone();
                        self.cancel_prediction();
                        if let Some(nn_word) = self.session.predict_v2_english_neural(
                            &left_context,
                            &word,
                            private,
                            &user_dict,
                        ) {
                            if nn_word.len() > word.len() {
                                let suffix = nn_word[word.len()..].to_string();
                                let next_sugg = DirectEnglishSuggestion::Completion {
                                    suffix,
                                    full_word: nn_word,
                                };
                                if cur_sugg.as_ref() != Some(&next_sugg) {
                                    if let Some(c) = self.contexts.get_mut(context_id) {
                                        c.direct_english.suggestion = Some(next_sugg.clone());
                                    }
                                    return Ok(self.build_direct_english_ghost_action(
                                        context_id,
                                        true,
                                        false,
                                        Some(&next_sugg),
                                    ));
                                }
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
                    if !private
                        && cfg.ai_rerank_enabled
                        && cfg.inline_prediction_enabled
                        && cfg.zero_query_prediction_enabled
                    {
                        self.cancel_prediction();
                        let nn_preds =
                            self.session
                                .zero_query_neural_predictions(&left_context, private, 3);
                        let mut added = false;
                        if let Some(c) = self.contexts.get_mut(context_id) {
                            for p in nn_preds {
                                if c.zero_query_preds.len() >= limit {
                                    break;
                                }
                                if !c.zero_query_preds.contains(&p) {
                                    c.zero_query_view_id = fresh();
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

    pub(super) fn native_click(
        &mut self,
        id: &str,
        index: usize,
        candidate: Option<u64>,
    ) -> Result<IbusAction, String> {
        if !self.current_target(id) || !self.contexts[id].deliveries.is_empty() {
            return Ok(self.empty_action(id, false, None));
        }
        self.input_action(id, |b| b.candidate_clicked(id, index, candidate))
    }

    pub fn candidate_clicked(
        &mut self,
        context_id: &str,
        page_index: usize,
        candidate_id: Option<u64>,
    ) -> Result<IbusAction, String> {
        if !self.current_target(context_id) || page_index >= PAGE_SIZE {
            return Ok(self.empty_action(context_id, false, None));
        }
        self.reload_config_if_changed();
        let Some(ctx) = self.contexts.get(context_id) else {
            return Ok(self.empty_action(context_id, false, None));
        };
        if candidate_id.is_none() {
            return Ok(self.empty_action(context_id, false, None));
        }
        let view = match &ctx.mode {
            ContextMode::Idle => {
                if ctx
                    .zero_query_expires_at
                    .is_some_and(|exp| Instant::now() >= exp)
                {
                    self.contexts
                        .get_mut(context_id)
                        .unwrap()
                        .clear_zero_query();
                    return Ok(self.empty_action(context_id, false, None));
                }
                self.build_zero_query_action(context_id, None)
            }
            ContextMode::Composing(comp) => Self::build_composing_action(
                context_id,
                ctx.composition_id,
                comp,
                None,
                self.config.get(),
            ),
            ContextMode::Converting(conv) => {
                Self::build_converting_action(context_id, ctx.composition_id, conv, None)
            }
        }
        .lookup;
        let ps = (view.page_size as usize).max(1);
        let idx = view.cursor_pos as usize / ps * ps + page_index;
        if !view.visible
            || candidate_id != view.candidate_id
            || page_index >= view.page_size as usize
            || idx >= view.candidates.len()
        {
            return Ok(self.empty_action(context_id, false, None));
        }
        match &ctx.mode {
            ContextMode::Idle => Ok(self.accept_zero_query(context_id, idx)),
            ContextMode::Composing(comp) => {
                self.accept_prediction(context_id, comp.clone(), idx, AfterCommit::Idle)
            }
            ContextMode::Converting(conv) => {
                let (tabs, active_tab_idx, _, _, _) = Self::converting_tab_projection(conv);
                let raw_idx = tabs
                    .get(active_tab_idx)
                    .and_then(|t| t.raw_indices.get(idx).copied())
                    .unwrap_or(idx);
                self.commit_conversion(context_id, conv.clone(), raw_idx, AfterCommit::Idle)
            }
        }
    }

    pub fn select_tab(
        &mut self,
        context_id: &str,
        tab_index: usize,
        candidate_id: Option<u64>,
    ) -> IbusAction {
        if !self.current_target(context_id) || candidate_id.is_none() {
            return self.empty_action(context_id, false, None);
        }
        self.reload_config_if_changed();
        let Some(ctx) = self.contexts.get_mut(context_id) else {
            return self.empty_action(context_id, false, None);
        };
        let comp_id = ctx.composition_id;
        let ContextMode::Converting(conv) = &mut ctx.mode else {
            return self.empty_action(context_id, false, None);
        };
        if !conv.cursor.is_visible() || candidate_id != Some(conv.view_id) {
            return self.empty_action(context_id, false, None);
        }
        let (tabs, _, _, _, _) = Self::converting_tab_projection(conv);
        if tabs.len() <= 1 || tab_index >= tabs.len() {
            return self.empty_action(context_id, false, None);
        }
        let available: Vec<CandidateTab> = tabs.iter().map(|t| t.tab).collect();
        conv.view_id = fresh();
        conv.navigating = true;
        conv.cursor.step(LookupEvent::SelectTab {
            tab_index,
            available: &available,
        });
        Self::build_converting_action(context_id, comp_id, conv, None)
    }

    pub fn tab_step(&mut self, context_id: &str, delta: isize) -> IbusAction {
        if !self.current_target(context_id) || delta == 0 {
            return self.empty_action(context_id, false, None);
        }
        self.reload_config_if_changed();
        let Some(ctx) = self.contexts.get_mut(context_id) else {
            return self.empty_action(context_id, false, None);
        };
        let comp_id = ctx.composition_id;
        let ContextMode::Converting(conv) = &mut ctx.mode else {
            return self.empty_action(context_id, false, None);
        };
        let (tabs, _, _, _, _) = Self::converting_tab_projection(conv);
        if !conv.cursor.is_visible() || tabs.len() <= 1 {
            return Self::build_converting_action(context_id, comp_id, conv, None);
        }
        let available: Vec<CandidateTab> = tabs.iter().map(|t| t.tab).collect();
        conv.view_id = fresh();
        conv.navigating = true;
        conv.cursor.step(LookupEvent::TabStep {
            delta,
            available: &available,
        });
        Self::build_converting_action(context_id, comp_id, conv, None)
    }

    pub fn page_step(&mut self, context_id: &str, page_delta: isize) -> IbusAction {
        if !self.current_target(context_id) || page_delta == 0 {
            return self.empty_action(context_id, false, None);
        }
        self.reload_config_if_changed();
        let Some(ctx) = self.contexts.get_mut(context_id) else {
            return self.empty_action(context_id, false, None);
        };
        let comp_id = ctx.composition_id;
        let ContextMode::Converting(conv) = &mut ctx.mode else {
            return self.empty_action(context_id, false, None);
        };
        let (_, _, candidates, _, _) = Self::converting_tab_projection(conv);
        let total = candidates.len();
        if total == 0 {
            return self.empty_action(context_id, false, None);
        }
        let dir = if page_delta > 0 {
            PageDirection::Next
        } else {
            PageDirection::Prev
        };
        conv.view_id = fresh();
        conv.navigating = true;
        conv.cursor.step(LookupEvent::PageStep { dir, total });
        Self::build_converting_action(context_id, comp_id, conv, None)
    }

    pub fn cursor_step(&mut self, context_id: &str, delta: isize) -> IbusAction {
        if !self.current_target(context_id) {
            return self.empty_action(context_id, false, None);
        }
        self.reload_config_if_changed();
        let Some(ctx) = self.contexts.get_mut(context_id) else {
            return self.empty_action(context_id, false, None);
        };
        let comp_id = ctx.composition_id;
        let ContextMode::Converting(conv) = &mut ctx.mode else {
            return self.empty_action(context_id, false, None);
        };
        let (_, _, candidates, _, _) = Self::converting_tab_projection(conv);
        let total = candidates.len();
        if total == 0 {
            return self.empty_action(context_id, false, None);
        }
        conv.view_id = fresh();
        conv.navigating = true;
        conv.cursor.step(LookupEvent::CursorStep { delta, total });
        Self::build_converting_action(context_id, comp_id, conv, None)
    }

    fn show_segment_edit(
        &mut self,
        context_id: &str,
        mut conv: ConvertingState,
        snapshot: Value,
    ) -> IbusAction {
        conv.view_id = fresh();
        conv.revision = snapshot["revision"].as_u64().unwrap_or(conv.revision);
        let selected = snapshot["selected_index"].as_u64().unwrap_or(0) as usize;
        conv.snapshot = snapshot;
        let total = Self::converting_candidate_count(&conv);
        conv.cursor
            .step(LookupEvent::SegmentChanged { selected, total });
        conv.navigating = true;
        let ctx = self.contexts.get_mut(context_id).unwrap();
        let action = Self::build_converting_action(context_id, ctx.composition_id, &conv, None);
        ctx.mode = ContextMode::Converting(conv);
        action
    }

    fn commit_conversion(
        &mut self,
        context_id: &str,
        conv: ConvertingState,
        selected: usize,
        next: AfterCommit,
    ) -> Result<IbusAction, String> {
        let mixed = conv.snapshot["detail"] == "temp_ascii_mixed";
        if !mixed && !self.session.can_commit(conv.revision) {
            return Ok(self.empty_action(context_id, false, None));
        }
        let text = Self::converting_selected_full_text(&conv, selected);
        if mixed {
            // Temporary ASCII suggestions do not belong to the conversion session.
            self.session.cancel();
            self.record_accepted_commit(context_id, &text, None, CommitSource::Other);
        } else {
            self.session.commit(conv.revision, &text)?;
            let reading = self
                .session
                .can_learn_choice(&text)
                .then_some(conv.buf.kana_prefix());
            // Record explicit non-top-1 non-repair selections into the bounded in-memory
            // correction ring (never when private or repair) for Bayesian transfer in Pure Rust v2.
            if selected > 0 && self.contexts[context_id].privacy == PrivacyMode::Normal {
                if let Some(r) = reading {
                    self.session.record_explicit_correction(r, &text);
                }
            }
            self.record_accepted_commit(
                context_id,
                &text,
                reading,
                CommitSource::Conversion(&conv),
            );
        }
        Ok(self.finish_commit(context_id, text, next))
    }

    fn commit_current_conversion(
        &mut self,
        context_id: &str,
        next: AfterCommit,
    ) -> Result<IbusAction, String> {
        let ContextMode::Converting(conv) = &self.contexts[context_id].mode else {
            return Ok(self.empty_action(context_id, false, None));
        };
        let (_, _, _, _, raw_selected) = Self::converting_tab_projection(conv);
        self.commit_conversion(context_id, conv.clone(), raw_selected, next)
    }

    fn finish_commit(&mut self, context_id: &str, text: String, next: AfterCommit) -> IbusAction {
        match next {
            AfterCommit::Start(ch) => self.start_composing(context_id, ch, Some(text)),
            AfterCommit::Idle => self.finish_commit_to_idle(context_id, text),
            AfterCommit::SwitchMode => self.empty_action(context_id, true, Some(text)),
        }
    }

    fn start_composing(
        &mut self,
        context_id: &str,
        ch: char,
        committed: Option<String>,
    ) -> IbusAction {
        let ctx = self.contexts.get_mut(context_id).unwrap();
        ctx.clear_zero_query();
        ctx.composition_id = ctx.composition_id.wrapping_add(1);
        let comp_id = ctx.composition_id;
        let mut comp = Self::new_composing_state_for_char(ch, self.config.get().auto_ascii_enabled);
        self.edit(context_id, &mut comp, false);
        let action =
            Self::build_composing_action(context_id, comp_id, &comp, committed, self.config.get());
        self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Composing(comp);
        action
    }

    pub fn is_direct_mode(&self, context_id: &str) -> bool {
        self.contexts
            .get(context_id)
            .is_some_and(|ctx| ctx.direct_mode)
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

        let is_short_common_complete =
            word.len() <= 4 && eng.word_log_freq(word).is_some_and(|lf| lf >= 16.5);
        if is_short_common_complete {
            return None;
        }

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
                let suffix = cased[word.len()..].to_string();
                if suffix.len() >= 2 {
                    return Some(DirectEnglishSuggestion::Completion {
                        suffix,
                        full_word: cased,
                    });
                }
            }
        }

        for (cand, score, matched_bigram) in eng.predict_words_scored(left_context, word, 4) {
            if cand.len() < word.len() + 2 {
                continue;
            }
            if !cand.to_ascii_lowercase().starts_with(&low) {
                continue;
            }
            if !matched_bigram && score < 14.5 {
                continue;
            }
            let suffix = cand[word.len()..].to_string();
            if suffix.len() >= 2 {
                return Some(DirectEnglishSuggestion::Completion {
                    suffix,
                    full_word: cand,
                });
            }
        }

        None
    }

    fn build_direct_english_ghost_action(
        &self,
        context_id: &str,
        handled: bool,
        had_ghost_before: bool,
        suggestion: Option<&DirectEnglishSuggestion>,
    ) -> IbusAction {
        let mut act = self.empty_action(context_id, handled, None);
        if let Some(DirectEnglishSuggestion::Completion { suffix, full_word }) = suggestion {
            act.preedit = PreeditView {
                visible: true,
                text: suffix.clone(),
                cursor_chars: 0,
                spans: vec![PreeditSpan {
                    text: suffix.clone(),
                    focused: false,
                    ghost: true,
                    no_underline: false,
                }],
                ghost_display: Some(full_word.clone()),
            };
        } else if had_ghost_before {
            act.dismiss_ui = true;
        }
        act
    }

    fn dismiss_direct_english_ghost(&mut self, context_id: &str) -> Option<IbusAction> {
        let had = self
            .contexts
            .get_mut(context_id)
            .map(|ctx| {
                let h = ctx.direct_english.suggestion.is_some();
                ctx.direct_english.clear_all();
                h
            })
            .unwrap_or(false);
        if had {
            let mut act = self.empty_action(context_id, false, None);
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
            return self.dismiss_direct_english_ghost(context_id);
        }

        if mods.is_release {
            return None;
        }

        if mods.ctrl || mods.alt || mods.super_or_meta {
            return self.dismiss_direct_english_ghost(context_id);
        }

        self.session.english_assist()?;

        match key {
            ImeKey::Tab if !mods.shift => {
                let sugg = self
                    .contexts
                    .get(context_id)
                    .and_then(|c| c.direct_english.suggestion.clone())?;
                let DirectEnglishSuggestion::Completion { suffix, full_word } = sugg;
                if let Some(ctx) = self.contexts.get_mut(context_id) {
                    ctx.direct_english.word_buf = full_word;
                    ctx.direct_english.suggestion = None;
                    ctx.direct_english.suppressed_word = None;
                    ctx.direct_english.ai_pred_pending = false;
                }
                // Append-only suffix commit: zero underline, zero `delete_surrounding_chars`,
                // works identically across Chrome, Electron, Safari, Notes, Windows, and Linux!
                let mut act = self.empty_action(context_id, true, Some(suffix));
                act.dismiss_ui = true;
                Some(act)
            }
            ImeKey::Escape => {
                let ctx = self.contexts.get_mut(context_id)?;
                if ctx.direct_english.suggestion.is_some() {
                    let suppressed = ctx.direct_english.word_buf.clone();
                    ctx.direct_english.suggestion = None;
                    ctx.direct_english.suppressed_word = Some(suppressed);
                    ctx.direct_english.ai_pred_pending = false;
                    let mut act = self.empty_action(context_id, true, None);
                    act.dismiss_ui = true;
                    Some(act)
                } else {
                    ctx.direct_english.ai_pred_pending = false;
                    None
                }
            }
            ImeKey::Space => {
                // Space ALWAYS passes straight through untouched (zero underline, zero delete).
                let had_ghost = if let Some(ctx) = self.contexts.get_mut(context_id) {
                    let had = ctx.direct_english.suggestion.is_some();
                    if !ctx.direct_english.word_buf.is_empty() {
                        let w = std::mem::take(&mut ctx.direct_english.word_buf);
                        ctx.append_context(&format!("{w} "));
                    } else {
                        ctx.append_context(" ");
                    }
                    ctx.direct_english.poisoned_token = false;
                    ctx.direct_english.suggestion = None;
                    ctx.direct_english.suppressed_word = None;
                    ctx.direct_english.ai_pred_pending = false;
                    had
                } else {
                    false
                };
                if had_ghost {
                    let mut act = self.empty_action(context_id, false, None);
                    act.dismiss_ui = true;
                    Some(act)
                } else {
                    None
                }
            }
            ImeKey::Backspace => {
                let (had_ghost, word_after, left_ctx, suppressed) = {
                    let ctx = self.contexts.get_mut(context_id)?;
                    let had = ctx.direct_english.suggestion.is_some();
                    ctx.direct_english.ai_pred_pending = false;
                    if !ctx.direct_english.word_buf.is_empty() {
                        ctx.direct_english.word_buf.pop();
                    } else {
                        ctx.direct_english.poisoned_token = false;
                    }
                    (
                        had,
                        ctx.direct_english.word_buf.clone(),
                        ctx.left_context.clone(),
                        ctx.direct_english.suppressed_word.clone(),
                    )
                };
                let next_sugg = if word_after.is_empty()
                    || suppressed.as_deref() == Some(word_after.as_str())
                {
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
                    && self
                        .contexts
                        .get(context_id)
                        .is_some_and(|c| c.privacy == PrivacyMode::Normal);
                if let Some(ctx) = self.contexts.get_mut(context_id) {
                    ctx.direct_english.suggestion = next_sugg.clone();
                    ctx.direct_english.ai_pred_pending = want_ai_en;
                }
                if next_sugg.is_some() || had_ghost || want_ai_en {
                    let mut act = self.build_direct_english_ghost_action(
                        context_id,
                        false,
                        had_ghost,
                        next_sugg.as_ref(),
                    );
                    if want_ai_en {
                        act.poll_after_ms = Some(90);
                    }
                    Some(act)
                } else {
                    None
                }
            }
            ImeKey::Char(ch) | ImeKey::DigitSelect(_, ch) => {
                let (had_ghost, word_after, left_ctx, suppressed, poisoned) = {
                    let ctx = self.contexts.get_mut(context_id)?;
                    ctx.direct_english.ai_pred_pending = false;
                    let had = ctx.direct_english.suggestion.is_some();
                    if ch.is_ascii_alphabetic() {
                        if !ctx.direct_english.poisoned_token
                            && ctx.direct_english.word_buf.len() < 32
                        {
                            ctx.direct_english.word_buf.push(ch);
                            if ctx.direct_english.suppressed_word.as_deref()
                                != Some(ctx.direct_english.word_buf.as_str())
                            {
                                ctx.direct_english.suppressed_word = None;
                            }
                        } else {
                            ctx.direct_english.word_buf.clear();
                            ctx.direct_english.poisoned_token = true;
                            ctx.direct_english.suggestion = None;
                        }
                    } else if ch.is_ascii_alphanumeric()
                        || matches!(ch, '_' | '/' | '.' | ':' | '@' | '-' | '\'' | '~')
                    {
                        ctx.direct_english.word_buf.clear();
                        ctx.direct_english.poisoned_token = true;
                        ctx.direct_english.suggestion = None;
                        ctx.direct_english.suppressed_word = None;
                    } else {
                        if !ctx.direct_english.word_buf.is_empty() {
                            let w = std::mem::take(&mut ctx.direct_english.word_buf);
                            ctx.append_context(&format!("{w}{ch}"));
                        } else {
                            let mut s = String::new();
                            s.push(ch);
                            ctx.append_context(&s);
                        }
                        ctx.direct_english.poisoned_token = false;
                        ctx.direct_english.suggestion = None;
                        ctx.direct_english.suppressed_word = None;
                    }
                    (
                        had,
                        ctx.direct_english.word_buf.clone(),
                        ctx.left_context.clone(),
                        ctx.direct_english.suppressed_word.clone(),
                        ctx.direct_english.poisoned_token,
                    )
                };
                let next_sugg = if poisoned
                    || word_after.is_empty()
                    || suppressed.as_deref() == Some(word_after.as_str())
                {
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
                let want_ai_en = !poisoned
                    && self.session.is_v2()
                    && cfg.ai_rerank_enabled
                    && word_after.len() >= 2
                    && suppressed.as_deref() != Some(word_after.as_str())
                    && self
                        .contexts
                        .get(context_id)
                        .is_some_and(|c| c.privacy == PrivacyMode::Normal);
                if let Some(ctx) = self.contexts.get_mut(context_id) {
                    ctx.direct_english.suggestion = next_sugg.clone();
                    ctx.direct_english.ai_pred_pending = want_ai_en;
                }
                if next_sugg.is_some() || had_ghost || want_ai_en {
                    let mut act = self.build_direct_english_ghost_action(
                        context_id,
                        false,
                        had_ghost,
                        next_sugg.as_ref(),
                    );
                    if want_ai_en {
                        act.poll_after_ms = Some(90);
                    }
                    Some(act)
                } else {
                    None
                }
            }
            _ => self.dismiss_direct_english_ghost(context_id),
        }
    }

    pub fn set_direct_mode(&mut self, context_id: &str, direct: bool) -> IbusAction {
        if self.sensitive(context_id) {
            return self.empty_action(context_id, false, None);
        }
        self.ensure_active_context(context_id);
        self.reload_config_if_changed();
        let committed = match self.contexts[context_id].mode.clone() {
            ContextMode::Composing(mut comp) => {
                self.invalidate(context_id, Event::Commit);
                let raw = comp.buf.finish();
                let shown = comp
                    .prediction
                    .selected()
                    .and_then(|idx| Self::selected_pred_preview(&comp, idx))
                    .or_else(|| comp.prediction.full_live(&raw).map(str::to_owned));
                let reading = (shown.is_some() && (!comp.temp_ascii || comp.temp_ascii_mixed_mode))
                    .then_some(raw.as_str());
                let text = shown.unwrap_or_else(|| raw.clone());
                self.commit_prediction(
                    context_id,
                    reading,
                    text,
                    Some(&comp.prediction),
                    AfterCommit::SwitchMode,
                )
                .commit_text
            }
            ContextMode::Converting(conv) => {
                let (_, _, _, _, raw_selected) = Self::converting_tab_projection(&conv);
                match self.commit_conversion(context_id, conv, raw_selected, AfterCommit::SwitchMode)
                {
                    Ok(action) => action.commit_text,
                    Err(_) => return self.keep_action(context_id),
                }
            }
            ContextMode::Idle => None,
        };
        self.cancel_prediction();
        self.session.cancel();
        let ctx = self.contexts.get_mut(context_id).unwrap();
        ctx.mode = ContextMode::Idle;
        ctx.clear_transient();
        if committed.is_none() || !self.confirm_delivery {
            self.session.clear_context();
        }
        ctx.direct_mode = direct;
        let mut act = self.empty_action(context_id, true, committed);
        act.dismiss_ui = true;
        act
    }

    pub fn toggle_direct_mode(&mut self, context_id: &str) -> IbusAction {
        let next = !self.is_direct_mode(context_id);
        self.set_direct_mode(context_id, next)
    }

    /// IBus/X11 keysym adapter delegating immediately to the OS-agnostic `process_ime_key`.
    pub fn process_key_event(
        &mut self,
        context_id: &str,
        keyval: u32,
        _keycode: u32,
        state: u32,
    ) -> Result<IbusAction, String> {
        if self.sensitive(context_id) {
            return Ok(self.empty_action(context_id, false, None));
        }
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
        if self.sensitive(context_id) {
            return Ok(self.empty_action(context_id, false, None));
        }
        if mods.is_release {
            return Ok(self.keep_action(context_id));
        }
        self.ensure_active_context(context_id);
        self.reload_config_if_changed();
        if self.contexts[context_id].privacy == PrivacyMode::Normal {
            self.predictions.activity();
        }
        if mods.super_or_meta {
            if let Some(dismissed) = self.dismiss_direct_english_ghost(context_id) {
                return Ok(dismissed);
            }
            return Ok(self.keep_action(context_id));
        }
        if matches!(
            self.contexts[context_id].pending_retro_fix,
            Some(PendingRetroFix::AwaitingDelivery { .. })
        ) {
            self.contexts.get_mut(context_id).unwrap().pending_retro_fix = None;
        }
        if let Some(ctx) = self.contexts.get_mut(context_id) {
            if ctx
                .zero_query_expires_at
                .is_some_and(|exp| std::time::Instant::now() >= exp)
            {
                ctx.clear_zero_query();
            }
        }
        let (direct_mode, mode_kind) = {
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
                    has_predictions: !c.prediction.words().is_empty(),
                    temp_ascii: c.temp_ascii,
                },
                ContextMode::Converting(_) => InputModeKind::Converting,
            };
            (ctx.direct_mode, mk)
        };
        let cfg = self.config.snapshot();
        let toggle_ascii_key = cfg.toggle_ascii_key;
        let cmd = InputKeyFsm::decide(mode_kind, key, mods, direct_mode, false, toggle_ascii_key);

        let live_tab = cfg.live_conversion_enabled
            && self.session.is_v2()
            && matches!(
                mode_kind,
                InputModeKind::Composing {
                    temp_ascii: false,
                    ..
                }
            )
            && key == ImeKey::Tab
            && !mods.shift
            && matches!(
                cmd,
                InputCommand::ComposingTabAccept
                    | InputCommand::ComposingCyclePred { reverse: false }
            );
        let cmd = if self.contexts[context_id].privacy == PrivacyMode::Private
            && matches!(cmd, InputCommand::ComposingCyclePred { reverse: false })
        {
            InputCommand::ComposingEnter
        } else if live_tab {
            InputCommand::ComposingStartConvert
        } else {
            cmd
        };
        match cmd {
            InputCommand::PassThrough { clear_idle_context } => {
                if direct_mode && self.contexts[context_id].privacy == PrivacyMode::Normal {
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
                        ctx.clear_transient();
                    }
                    self.session.clear_context();
                }
                Ok(self.keep_action(context_id))
            }
            InputCommand::ToggleDirectMode => Ok(self.toggle_direct_mode(context_id)),
            InputCommand::SetDirectMode(direct) => Ok(self.set_direct_mode(context_id, direct)),
            InputCommand::ApplyRetroFix => Ok(self
                .apply_pending_retro_fix(context_id)
                .unwrap_or_else(|| self.empty_action(context_id, false, None))),
            InputCommand::CommitLiteral(lit) => {
                self.record_accepted_commit(context_id, lit, None, CommitSource::Other);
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
                let idx = self.contexts[context_id].zero_query_selected.unwrap_or(0);
                Ok(self.accept_zero_query(context_id, idx))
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
                    ctx.zero_query_view_id = fresh();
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
                        ctx.clear_transient();
                    }
                }
                if clear_idle_context {
                    self.session.break_chain();
                }
                let mut act = self.empty_action(context_id, !pass_through, None);
                act.dismiss_ui = true;
                Ok(act)
            }
            InputCommand::StartComposing(ch) => Ok(self.start_composing(context_id, ch, None)),
            InputCommand::ComposingEscape
            | InputCommand::ComposingBackspace
            | InputCommand::ComposingDelete
            | InputCommand::ComposingMoveCursor(_)
            | InputCommand::ComposingHome
            | InputCommand::ComposingEnd => {
                let ContextMode::Composing(mut comp) = self.contexts[context_id].mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                self.cancel_prediction();
                if comp.prediction.selected().is_some()
                    && matches!(
                        cmd,
                        InputCommand::ComposingEscape | InputCommand::ComposingBackspace
                    )
                {
                    comp.prediction.step(Event::Release, Instant::now());
                } else {
                    let edited = match cmd {
                        InputCommand::ComposingBackspace => {
                            comp.buf.backspace();
                            true
                        }
                        InputCommand::ComposingDelete => comp.buf.delete(),
                        InputCommand::ComposingMoveCursor(delta) => {
                            comp.buf.move_cursor(delta);
                            false
                        }
                        InputCommand::ComposingHome => {
                            comp.buf.move_home();
                            false
                        }
                        InputCommand::ComposingEnd => {
                            comp.buf.move_end();
                            false
                        }
                        InputCommand::ComposingEscape => false,
                        _ => unreachable!(),
                    };
                    if comp.buf.is_empty() || matches!(cmd, InputCommand::ComposingEscape) {
                        self.invalidate(context_id, Event::End);
                        self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Idle;
                        return Ok(self.empty_action(context_id, true, None));
                    }
                    if edited {
                        self.edit(context_id, &mut comp, false);
                    } else {
                        comp.prediction.step(Event::Clear, Instant::now());
                    }
                }
                let ctx = self.contexts.get_mut(context_id).unwrap();
                let action =
                    Self::build_composing_action(context_id, ctx.composition_id, &comp, None, &cfg);
                ctx.mode = ContextMode::Composing(comp);
                Ok(action)
            }
            InputCommand::ComposingEnter => {
                let ContextMode::Composing(mut comp) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                if let Some(idx) = comp.prediction.selected() {
                    return self.accept_prediction(context_id, comp, idx, AfterCommit::Idle);
                }
                // finish() promotes a pending consonant to a character. Check eligibility first.
                let auto = !comp.temp_ascii
                    && cfg.live_conversion_enabled
                    && cfg.ai_rerank_enabled
                    && self.session.is_v2()
                    && self.contexts[context_id].privacy == PrivacyMode::Normal
                    && LIVE_READING_LEN.contains(&comp.lookup_reading(true).chars().count());
                let prepared = auto.then(|| self.take_full(&comp)).flatten();
                self.invalidate(context_id, Event::Commit);
                let raw_reading = comp.buf.finish();
                let live = if auto && LIVE_READING_LEN.contains(&raw_reading.chars().count()) {
                    comp.prediction
                        .full_live(&raw_reading)
                        .map(|text| (text.to_owned(), !comp.prediction.can_learn(text)))
                        .or_else(|| {
                            self.session.live_commit(
                                &raw_reading,
                                comp.buf.raw_ascii(),
                                &self.contexts[context_id].combined_context(),
                                prepared,
                            )
                        })
                } else {
                    None
                };
                let (committed, repair) = live.unwrap_or_else(|| (raw_reading.clone(), false));
                let reading = (!repair && committed != raw_reading).then_some(raw_reading.as_str());
                Ok(self.commit_prediction(
                    context_id,
                    reading,
                    committed,
                    Some(&comp.prediction),
                    AfterCommit::Idle,
                ))
            }
            InputCommand::ComposingTabAccept => {
                let ContextMode::Composing(mut comp) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                if !comp.prediction.words().is_empty()
                    && (comp.temp_ascii_mixed_mode
                        || (!comp.temp_ascii
                            && cfg.inline_prediction_enabled
                            && !cfg.prediction_enabled))
                {
                    let idx = comp.prediction.selected().unwrap_or(0);
                    return self.accept_prediction(context_id, comp, idx, AfterCommit::Idle);
                }
                if comp.temp_ascii {
                    if !comp.prediction.words().is_empty()
                        && (cfg.inline_prediction_enabled || comp.prediction.selected().is_some())
                    {
                        self.session.engine.cancel_current();
                        let idx = comp
                            .prediction
                            .selected()
                            .unwrap_or(0)
                            .min(comp.prediction.words().len() - 1);
                        comp.apply_ascii_choice(idx);
                        comp.prediction.step(Event::Clear, Instant::now());
                        comp.temp_ascii_mixed_mode = false;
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
                self.select_prediction(context_id, Event::Select { reverse: false })
            }
            InputCommand::ComposingCyclePred { reverse } => {
                self.select_prediction(context_id, Event::Select { reverse })
            }
            InputCommand::ComposingStepPredDown => {
                self.select_prediction(context_id, Event::Select { reverse: false })
            }
            InputCommand::ComposingStepPredUp => {
                let ContextMode::Composing(comp) = &self.contexts[context_id].mode else {
                    unreachable!()
                };
                let event = match comp.prediction.selected() {
                    Some(0) => Event::Release,
                    Some(_) => Event::Select { reverse: true },
                    None => Event::Keep,
                };
                self.select_prediction(context_id, event)
            }
            InputCommand::ComposingTransform(tf) => {
                let ContextMode::Composing(comp) = &self.contexts[context_id].mode else {
                    unreachable!()
                };
                let event = Event::transform(tf, &comp.buf);
                self.select_prediction(context_id, event)
            }
            InputCommand::ComposingStartConvert => {
                let ContextMode::Composing(mut comp) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                let prepared = self.take_full(&comp);
                self.invalidate(context_id, Event::Convert);
                let mut buf = comp.buf.clone();
                let reading = buf.finish();
                let raw_ascii = buf.raw_ascii();
                if reading.trim().is_empty() {
                    self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Idle;
                    return Ok(self.empty_action(context_id, true, None));
                }
                let (left_ctx, combined_context, private, comp_id) = {
                    let ctx = self.contexts.get(context_id).unwrap();
                    (
                        ctx.left_context.clone(),
                        ctx.combined_context(),
                        ctx.privacy == PrivacyMode::Private,
                        ctx.composition_id,
                    )
                };
                if comp.temp_ascii && !private {
                    let mut mixed_cands =
                        if comp.temp_ascii_mixed_mode && !comp.prediction.words().is_empty() {
                            comp.prediction.words().to_vec()
                        } else {
                            self.session
                                .convert_uppercase_mixed(raw_ascii, &left_ctx, private)
                        };
                    if !mixed_cands.is_empty() {
                        if !mixed_cands.iter().any(|c| c == raw_ascii) {
                            mixed_cands.push(raw_ascii.to_owned());
                        }
                        let candidates_json: Vec<Value> =
                            mixed_cands.iter().map(|t| json!({"text": t})).collect();
                        let initial_selected = comp.prediction.selected().unwrap_or(0);
                        let conv = ConvertingState {
                            view_id: fresh(),
                            buf: PreeditBuffer::from_kana(reading),
                            revision: 0,
                            snapshot: json!({
                                "phase": "base",
                                "detail": "temp_ascii_mixed",
                                "revision": 0,
                                "candidates": candidates_json,
                            }),
                            cursor: CandidateCursor::visible(initial_selected, mixed_cands.len()),
                            navigating: live_tab,
                        };
                        let action =
                            Self::build_converting_action(context_id, comp_id, &conv, None);
                        self.contexts.get_mut(context_id).unwrap().mode =
                            ContextMode::Converting(conv);
                        return Ok(action);
                    }
                }
                let snapshot = match self.session.submit_inner_options(
                    Request {
                        reading,
                        context: combined_context,
                        kind: InputKind::Normal,
                        private,
                    },
                    raw_ascii,
                    false,
                    true,
                    prepared,
                ) {
                    Ok(snap) => snap,
                    Err(error) => {
                        comp.prediction = Prediction::default();
                        self.contexts.get_mut(context_id).unwrap().mode =
                            ContextMode::Composing(comp);
                        return Err(error);
                    }
                };
                let revision = snapshot["revision"].as_u64().unwrap_or(0);
                if !private {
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
                let show_popup = cfg.live_conversion_enabled
                    || !cfg.show_candidates_on_second_space
                    || key == ImeKey::Down;
                let total = snapshot["candidates"].as_array().map_or(0, |a| a.len());
                let conv = ConvertingState {
                    view_id: fresh(),
                    buf,
                    revision,
                    snapshot,
                    cursor: if show_popup {
                        CandidateCursor::visible(0, total)
                    } else {
                        CandidateCursor::hidden()
                    },
                    navigating: live_tab,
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
                if let Some(idx) = comp.prediction.selected() {
                    return self.accept_prediction(context_id, comp, idx, AfterCommit::Start(ch));
                }
                if comp.temp_ascii {
                    comp.buf.push_raw_ascii(ch);
                } else if comp.buf.push_char(ch) && cfg.auto_ascii_enabled {
                    comp.temp_ascii = comp.buf.try_auto_ascii();
                }
                self.edit(context_id, &mut comp, true);
                let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                let action = Self::build_composing_action(context_id, comp_id, &comp, None, &cfg);
                self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Composing(comp);
                Ok(action)
            }
            InputCommand::ComposingInsertSpace => {
                let ContextMode::Composing(mut comp) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                if let Some(idx) = comp.prediction.selected() {
                    comp.apply_ascii_choice(idx);
                }
                comp.buf.push_raw_ascii(' ');
                self.edit(context_id, &mut comp, false);
                let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                let action = Self::build_composing_action(context_id, comp_id, &comp, None, &cfg);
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
                    context_id, comp_id, &comp, None, &cfg,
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
                    buf: conv.buf,
                    ..ComposingState::default()
                };
                self.edit(context_id, &mut comp, false);
                let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                let action = Self::build_composing_action(context_id, comp_id, &comp, None, &cfg);
                self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Composing(comp);
                Ok(action)
            }
            InputCommand::ConvertingCursorStep(delta) => Ok(self.cursor_step(context_id, delta)),
            InputCommand::ConvertingPageStep(delta) => Ok(self.page_step(context_id, delta)),
            InputCommand::ConvertingTabStep(delta) => {
                let has_multi_tabs = matches!(
                    &self.contexts[context_id].mode,
                    ContextMode::Converting(conv)
                        if conv.cursor.is_visible()
                            && Self::converting_tab_projection(conv).0.len() > 1
                );
                if has_multi_tabs {
                    Ok(self.tab_step(context_id, delta))
                } else {
                    Ok(self.cursor_step(context_id, delta))
                }
            }
            InputCommand::ConvertingSelectNumber(page_idx) => {
                let ctx = &self.contexts[context_id];
                let ContextMode::Converting(conv) = &ctx.mode else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                if conv.cursor.is_visible() {
                    let (tabs, active_tab_idx, candidates, _, _) =
                        Self::converting_tab_projection(conv);
                    if let Some(tab_idx) = conv.cursor.index_for_page_row(page_idx, candidates.len())
                    {
                        let raw_idx = tabs
                            .get(active_tab_idx)
                            .and_then(|t| t.raw_indices.get(tab_idx).copied())
                            .unwrap_or(tab_idx);
                        self.commit_conversion(context_id, conv.clone(), raw_idx, AfterCommit::Idle)
                    } else {
                        // Out-of-bounds digit (e.g. '6'..'8' in 5-row Compact mode): swallow cleanly
                        // with handled=true so OS frontends never leak the digit or drop preedit.
                        Ok(Self::build_converting_action(
                            context_id,
                            ctx.composition_id,
                            conv,
                            None,
                        ))
                    }
                } else {
                    let ch = char::from_digit((page_idx + 1) as u32, 10).unwrap_or('1');
                    self.commit_current_conversion(context_id, AfterCommit::Start(ch))
                }
            }
            InputCommand::ConvertingDeleteHistory => {
                let ctx = &self.contexts[context_id];
                let ContextMode::Converting(conv) = &ctx.mode else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                if ctx.privacy == PrivacyMode::Private
                    || !self.session.engine.learning_enabled()
                    || !self.session.can_commit(conv.revision)
                {
                    return Ok(Self::build_converting_action(
                        context_id,
                        ctx.composition_id,
                        conv,
                        None,
                    ));
                }
                let focused = conv.snapshot["focused_segment"].as_u64().unwrap_or(0) as usize;
                let selection = if conv.snapshot["detail"] == "segment_editing" {
                    &conv.snapshot["segments"][focused]
                } else {
                    &conv.snapshot
                };
                let reading = selection["reading"]
                    .as_str()
                    .unwrap_or(conv.buf.kana_prefix());
                let (_, _, _, _, raw_selected) = Self::converting_tab_projection(conv);
                let surface = selection["candidates"][raw_selected]["text"].as_str();
                if !surface.is_some_and(|s| self.session.delete_learning_entry(reading, s)) {
                    return Ok(Self::build_converting_action(
                        context_id,
                        ctx.composition_id,
                        conv,
                        None,
                    ));
                }
                // Candidate indices also address segment and span data held by Session.
                // Never edit just the displayed list after deleting a learned entry.
                self.discard_candidates();
                let ctx = &self.contexts[context_id];
                let ContextMode::Composing(comp) = &ctx.mode else {
                    unreachable!("discarding conversion must restore its reading");
                };
                Ok(Self::build_composing_action(
                    context_id,
                    ctx.composition_id,
                    comp,
                    None,
                    &cfg,
                ))
            }
            InputCommand::ConvertingTransform(tf) => {
                let ContextMode::Converting(conv) =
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
                    let snapshot = self.session.transform_focused_segment(conv.revision, tf)?;
                    return Ok(self.show_segment_edit(context_id, conv, snapshot));
                }
                self.session.cancel();
                let event = Event::transform(tf, &conv.buf);
                let mut comp = ComposingState {
                    buf: conv.buf,
                    ..ComposingState::default()
                };
                comp.prediction.step(event, Instant::now());
                let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                let action = Self::build_composing_action(context_id, comp_id, &comp, None, &cfg);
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
                let (_, _, _, _, raw_selected) = Self::converting_tab_projection(&conv);
                let Ok(next_snap) = self.session.resize_selected_segment(
                    conv.revision,
                    focused,
                    delta,
                    Some(raw_selected),
                ) else {
                    return Ok(Self::build_converting_action(
                        context_id, comp_id, &conv, None,
                    ));
                };
                Ok(self.show_segment_edit(context_id, conv, next_snap))
            }
            InputCommand::ConvertingSegmentFocus(step) => {
                let ContextMode::Converting(conv) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                let focused = conv.snapshot["focused_segment"].as_u64().unwrap_or(0) as usize;
                let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                let (tabs, _, _, _, raw_selected) = Self::converting_tab_projection(&conv);
                let seg_len = conv.snapshot["candidate_segments"]
                    .get(raw_selected)
                    .and_then(|v| v.as_array())
                    .or_else(|| conv.snapshot["segments"].as_array())
                    .map_or(0, |arr| arr.len());
                if seg_len <= 1 {
                    if conv.cursor.is_visible() && tabs.len() > 1 {
                        return Ok(self.tab_step(context_id, step));
                    }
                    return Ok(Self::build_converting_action(
                        context_id, comp_id, &conv, None,
                    ));
                }
                let target = (focused as isize + step).rem_euclid(seg_len as isize) as usize;
                let next_snap = self.session.select_segment(
                    conv.revision,
                    target,
                    None,
                    Some(raw_selected),
                )?;
                Ok(self.show_segment_edit(context_id, conv, next_snap))
            }
            InputCommand::ConvertingCommit => {
                self.commit_current_conversion(context_id, AfterCommit::Idle)
            }
            InputCommand::ConvertingPartialCommit => {
                let ContextMode::Converting(conv) =
                    self.contexts.get(context_id).unwrap().mode.clone()
                else {
                    return Ok(self.empty_action(context_id, false, None));
                };
                let detail = conv.snapshot["detail"].as_str().unwrap_or("");
                let focused = conv.snapshot["focused_segment"].as_u64().unwrap_or(0) as usize;
                let (_, _, _, _, selected) = Self::converting_tab_projection(&conv);
                let seg_arr_opt = if detail == "segment_editing" {
                    conv.snapshot["segments"].as_array()
                } else {
                    conv.snapshot["candidate_segments"]
                        .get(selected)
                        .and_then(|v| v.as_array())
                        .or_else(|| conv.snapshot["segments"].as_array())
                };
                let Some(segs) = seg_arr_opt.filter(|s| s.len() > 1 && focused + 1 < s.len())
                else {
                    return self.commit_conversion(context_id, conv, selected, AfterCommit::Idle);
                };

                if !self.session.can_commit(conv.revision) {
                    return Ok(self.empty_action(context_id, false, None));
                }
                let mut committed_prefix = String::new();
                let mut verified = true;
                let mut committed_reading = String::new();
                for (i, seg) in segs.iter().enumerate().take(focused + 1) {
                    let r = seg["reading"].as_str().unwrap_or("");
                    committed_reading.push_str(r);
                    let t = if detail == "segment_editing" && i == focused {
                        seg["candidates"]
                            .as_array()
                            .and_then(|c| c.get(selected))
                            .and_then(|c| c["text"].as_str())
                            .or_else(|| seg["selected_text"].as_str())
                            .unwrap_or(r)
                    } else {
                        seg["selected_text"].as_str().unwrap_or(r)
                    };
                    verified &= self.session.can_learn_segment(i, t);
                    committed_prefix.push_str(t);
                }
                let mut tail_reading = String::new();
                for seg in segs.iter().skip(focused + 1) {
                    if let Some(r) = seg["reading"].as_str() {
                        tail_reading.push_str(r);
                    }
                }
                if committed_prefix.is_empty() || tail_reading.is_empty() {
                    return self.commit_conversion(context_id, conv, selected, AfterCommit::Idle);
                }

                self.session.cancel();
                self.record_accepted_commit(
                    context_id,
                    &committed_prefix,
                    verified.then_some(committed_reading.as_str()),
                    CommitSource::Other,
                );
                let ctx = self.contexts.get_mut(context_id).unwrap();
                ctx.composition_id = ctx.composition_id.wrapping_add(1);
                let comp_id = ctx.composition_id;
                let Ok(next_snap) = self.session.submit_unified_with_raw_ascii(
                    Request {
                        reading: tail_reading.clone(),
                        context: ctx.combined_context(),
                        kind: InputKind::Normal,
                        private: ctx.privacy == PrivacyMode::Private,
                    },
                    "",
                    false,
                    true,
                ) else {
                    // Delivery of the accepted prefix cannot depend on the next conversion.
                    self.session.cancel();
                    let comp = ComposingState {
                        buf: PreeditBuffer::from_kana(tail_reading),
                        ..ComposingState::default()
                    };
                    let action = Self::build_composing_action(
                        context_id,
                        comp_id,
                        &comp,
                        Some(committed_prefix),
                        &cfg,
                    );
                    ctx.mode = ContextMode::Composing(comp);
                    return Ok(action);
                };
                let next_rev = next_snap["revision"].as_u64().unwrap_or(0);
                let next_conv = ConvertingState {
                    view_id: fresh(),
                    buf: PreeditBuffer::from_kana(tail_reading),
                    revision: next_rev,
                    snapshot: next_snap,
                    cursor: CandidateCursor::hidden(),
                    navigating: false,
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
                self.commit_current_conversion(context_id, AfterCommit::Start(ch))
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
    pub fn reconvert(
        &mut self,
        context_id: &str,
        selected_text: &str,
    ) -> Result<IbusAction, String> {
        if self.sensitive(context_id) {
            return Ok(self.empty_action(context_id, false, None));
        }
        self.ensure_active_context(context_id);
        self.reload_config_if_changed();
        if !self.allows_host_text(context_id) || selected_text.trim().is_empty() {
            return Ok(self.empty_action(context_id, false, None));
        }
        let trimmed = selected_text.trim();
        let reading = self.session.reading_for_surface(trimmed);
        if reading.trim().is_empty() {
            return Ok(self.empty_action(context_id, false, None));
        }
        self.cancel_prediction();
        self.invalidate(context_id, Event::Clear);
        let (combined_context, private, comp_id) = {
            let ctx = self.contexts.get_mut(context_id).unwrap();
            ctx.composition_id = ctx.composition_id.wrapping_add(1);
            (
                ctx.combined_context(),
                ctx.privacy == PrivacyMode::Private,
                ctx.composition_id,
            )
        };
        let snap = self.session.submit_unified_with_raw_ascii(
            Request {
                reading: reading.clone(),
                context: combined_context,
                kind: InputKind::Normal,
                private,
            },
            "",
            false,
            true,
        )?;
        let rev = snap["revision"].as_u64().unwrap_or(0);
        let total = snap["candidates"].as_array().map_or(0, |a| a.len());
        let conv = ConvertingState {
            view_id: fresh(),
            buf: PreeditBuffer::from_kana(reading),
            revision: rev,
            snapshot: snap,
            cursor: CandidateCursor::visible(0, total),
            navigating: false,
        };
        let action = Self::build_converting_action(context_id, comp_id, &conv, None);
        self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Converting(conv);
        Ok(action)
    }
}

#[test]
fn live_conversion_checks_the_full_reading_at_the_length_limit() {
    // Typing stops at 256, but a restored reading can be longer.
    for len in [256, 257] {
        let mut b = super::tests::live_bridge(|_, _, _| vec!["変換済".into()]);
        b.focus_in("a");
        let reading = "あ".repeat(len);
        let mut comp = ComposingState {
            buf: PreeditBuffer::from_kana(reading.clone()),
            ..Default::default()
        };
        b.edit("a", &mut comp, false);
        assert_eq!(comp.prediction.job().is_some(), len == 256);
        b.contexts.get_mut("a").unwrap().mode = ContextMode::Composing(comp);
        let enter = b.process_key_event("a", IBUS_KEY_RETURN, 0, 0).unwrap();
        let expected = if len == 256 { "変換済" } else { &reading };
        assert_eq!(enter.commit_text.as_deref(), Some(expected));
    }
}

#[cfg(test)]
mod correction_tests {
    use super::*;

    #[test]
    fn correction_uses_only_the_latest_adjacent_commits_and_is_consumed_once() {
        let session = Session::new(crate::engine::Engine::new(
            crate::dictionary::Dictionary::demo(),
            None,
            std::time::Duration::from_millis(100),
        ));
        let mut bridge = IbusBridge::new(session);
        bridge.session.set_test_convert(|_, _, _| Vec::new());
        let id = "retro";
        for key in [IBUS_KEY_RETURN, b'1' as u32, b'a' as u32] {
            bridge.reset(id);
            for byte in b"hashi" {
                bridge
                    .process_key_event(id, u32::from(*byte), 0, 0)
                    .unwrap();
            }
            bridge.process_key_event(id, IBUS_KEY_SPACE, 0, 0).unwrap();
            bridge.cursor_step(id, 0);
            let first = bridge.process_key_event(id, key, 0, 0).unwrap();
            if key != b'a' as u32 {
                bridge.process_key_event(id, b'a' as u32, 0, 0).unwrap();
            }
            bridge.process_key_event(id, b'i' as u32, 0, 0).unwrap();
            bridge.process_key_event(id, IBUS_KEY_RETURN, 0, 0).unwrap();
            let Some(PendingRetroFix::Review {
                previous,
                right_context,
            }) = &bridge.contexts[id].pending_retro_fix
            else {
                panic!("expected two adjacent commits to be eligible for review after key {key}");
            };
            assert_eq!(Some(&previous.committed), first.commit_text.as_ref());
            assert_eq!(right_context, "あい");
            // No real model is installed. A declined check must still consume the pair.
            let check = bridge
                .process_key_event(id, b'z' as u32, 0, IBUS_MOD1_MASK)
                .unwrap();
            assert!(check.commit_text.is_none());
            assert!(bridge.contexts[id].pending_retro_fix.is_none());
        }
    }

    #[test]
    fn stale_or_expired_deferred_commit_cannot_be_delivered() {
        let mut b = IbusBridge::new(Session::new(crate::engine::Engine::new(
            crate::dictionary::Dictionary::demo(), None, std::time::Duration::from_millis(30),
        )));
        b.focus_in("test");
        let generation = b.contexts["test"].privacy_generation;
        b.contexts.get_mut("test").unwrap().deliveries.push_back((1, Instant::now()));
        assert!(b.validate_edit("test", generation, Some(1)));
        assert!(!b.validate_edit("test", generation, Some(2)));
        b.contexts.get_mut("test").unwrap().deliveries[0].1 =
            Instant::now() - std::time::Duration::from_secs(31);
        assert!(!b.validate_edit("test", generation, Some(1)));
    }

    #[test]
    fn only_a_verified_delivery_can_teach_a_replacement_once() {
        for outcome in [
            "accepted", "rejected", "expired", "edited", "private", "focus", "reset",
            "early_match", "early_mismatch", "early_abort", "early_changed",
        ] {
            let mut b = IbusBridge::new(Session::new(crate::engine::Engine::new(
                crate::dictionary::Dictionary::demo(),
                None,
                std::time::Duration::from_millis(30),
            )));
            b.set_learning(true);
            b.focus_in("test");
            let old = "橋を使う";
            let expected = "箸を使う";
            let ctx = b.contexts.get_mut("test").unwrap();
            ctx.left_context = old.into();
            ctx.pending_retro_fix = Some(PendingRetroFix::AwaitingDelivery {
                reading: "はし".into(),
                surface: "箸".into(),
                at: Instant::now()
                    - std::time::Duration::from_secs(if outcome == "expired" { 31 } else { 0 }),
            });
            ctx.deliveries.push_back((42, Instant::now()));
            if outcome.starts_with("early_") {
                b.set_surrounding_text("test", if outcome == "early_mismatch" { old } else { expected }, 4);
                if outcome == "early_changed" {
                    b.set_surrounding_text("test", old, 4);
                }
                assert_eq!(b.session.engine.learning_len(), 0);
            }
            match outcome {
                "rejected" => {
                    b.set_surrounding_text("test", old, 4);
                }
                "edited" => {
                    b.process_key_event("test", 'a' as u32, 0, 0).unwrap();
                }
                "private" => {
                    b.set_content_type("test", 0, IBUS_INPUT_HINT_PRIVATE);
                }
                "focus" => {
                    b.focus_in("other");
                    b.focus_in("test");
                }
                "reset" => {
                    b.reset("test");
                }
                _ => {}
            }
            assert!(!b.applied("test", 41, true, true));
            b.applied("test", 42, outcome != "early_abort", !outcome.starts_with("early_") && outcome != "rejected");
            assert!(!b.applied("test", 42, true, true));
            for _ in 0..2 {
                b.set_surrounding_text("test", expected, 4);
            }
            let entries = b.session.engine.learning_entries_snapshot();
            assert_eq!(
                entries.len(),
                usize::from(outcome == "accepted"),
                "{outcome}"
            );
            assert!(entries
                .iter()
                .all(|(r, s, n, _)| r == "はし" && s == "箸" && *n == 1));
        }
    }
}
