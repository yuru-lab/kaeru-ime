use crate::interaction::Session;
use crate::{InputKind, Request};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void, CStr, CString};
use std::io::{BufRead, BufReader, Write};
use std::sync::{Mutex, OnceLock};

pub const IBUS_SHIFT_MASK: u32 = 1 << 0;
pub const IBUS_CONTROL_MASK: u32 = 1 << 2;
pub const IBUS_MOD1_MASK: u32 = 1 << 3;
pub const IBUS_SUPER_MASK: u32 = 1 << 26;
pub const IBUS_META_MASK: u32 = 1 << 28;
pub const IBUS_RELEASE_MASK: u32 = 1 << 30;

pub const IBUS_KEY_BACKSPACE: u32 = 0xff08;
pub const IBUS_KEY_TAB: u32 = 0xff09;
pub const IBUS_KEY_RETURN: u32 = 0xff0d;
pub const IBUS_KEY_ESCAPE: u32 = 0xff1b;
pub const IBUS_KEY_HENKAN: u32 = 0xff23;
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
pub const IBUS_KEY_SPACE: u32 = 0x0020;

pub const IBUS_INPUT_PURPOSE_PASSWORD: u32 = 8;
pub const IBUS_INPUT_PURPOSE_PIN: u32 = 9;
pub const IBUS_INPUT_HINT_PRIVATE: u32 = 1 << 11;

const PAGE_SIZE: usize = 8;

fn build_romaji_map() -> HashMap<String, String> {
    let mut map = HashMap::new();
    let base = [
        ("a", "あ"),
        ("i", "い"),
        ("u", "う"),
        ("e", "え"),
        ("o", "お"),
        ("ka", "か"),
        ("ki", "き"),
        ("ku", "く"),
        ("ke", "け"),
        ("ko", "こ"),
        ("sa", "さ"),
        ("si", "し"),
        ("shi", "し"),
        ("su", "す"),
        ("se", "せ"),
        ("so", "そ"),
        ("ta", "た"),
        ("ti", "ち"),
        ("chi", "ち"),
        ("tu", "つ"),
        ("tsu", "つ"),
        ("te", "て"),
        ("to", "と"),
        ("na", "な"),
        ("ni", "に"),
        ("nu", "ぬ"),
        ("ne", "ね"),
        ("no", "の"),
        ("ha", "は"),
        ("hi", "ひ"),
        ("hu", "ふ"),
        ("fu", "ふ"),
        ("he", "へ"),
        ("ho", "ほ"),
        ("ma", "ま"),
        ("mi", "み"),
        ("mu", "む"),
        ("me", "め"),
        ("mo", "も"),
        ("ya", "や"),
        ("yu", "ゆ"),
        ("yo", "よ"),
        ("ra", "ら"),
        ("ri", "り"),
        ("ru", "る"),
        ("re", "れ"),
        ("ro", "ろ"),
        ("wa", "わ"),
        ("wo", "を"),
        ("wi", "うぃ"),
        ("we", "うぇ"),
        ("ga", "が"),
        ("gi", "ぎ"),
        ("gu", "ぐ"),
        ("ge", "げ"),
        ("go", "ご"),
        ("za", "ざ"),
        ("zi", "じ"),
        ("ji", "じ"),
        ("zu", "ず"),
        ("ze", "ぜ"),
        ("zo", "ぞ"),
        ("da", "だ"),
        ("di", "ぢ"),
        ("du", "づ"),
        ("de", "で"),
        ("do", "ど"),
        ("ba", "ば"),
        ("bi", "び"),
        ("bu", "ぶ"),
        ("be", "べ"),
        ("bo", "ぼ"),
        ("pa", "ぱ"),
        ("pi", "ぴ"),
        ("pu", "ぷ"),
        ("pe", "ぺ"),
        ("po", "ぽ"),
        ("va", "ゔぁ"),
        ("vi", "ゔぃ"),
        ("vu", "ゔ"),
        ("ve", "ゔぇ"),
        ("vo", "ゔぉ"),
        ("fa", "ふぁ"),
        ("fi", "ふぃ"),
        ("fe", "ふぇ"),
        ("fo", "ふぉ"),
        ("she", "しぇ"),
        ("je", "じぇ"),
        ("che", "ちぇ"),
        ("thi", "てぃ"),
        ("dhi", "でぃ"),
        ("twu", "とぅ"),
        ("dwu", "どぅ"),
        ("-", "ー"),
        (",", "、"),
        (".", "。"),
        ("[", "「"),
        ("]", "」"),
    ];
    for (k, v) in base {
        map.insert(k.to_string(), v.to_string());
    }
    let yoon_prefixes = [
        ("ky", "き"),
        ("gy", "ぎ"),
        ("sy", "し"),
        ("sh", "し"),
        ("zy", "じ"),
        ("jy", "じ"),
        ("j", "じ"),
        ("ty", "ち"),
        ("ch", "ち"),
        ("cy", "ち"),
        ("dy", "ぢ"),
        ("ny", "に"),
        ("hy", "ひ"),
        ("by", "び"),
        ("py", "ぴ"),
        ("my", "み"),
        ("ry", "り"),
    ];
    for (prefix, kana) in yoon_prefixes {
        for (vowel, small) in [("a", "ゃ"), ("u", "ゅ"), ("o", "ょ")] {
            map.insert(format!("{prefix}{vowel}"), format!("{kana}{small}"));
        }
    }
    let small_kana = [
        ("a", "ぁ"),
        ("i", "ぃ"),
        ("u", "ぅ"),
        ("e", "ぇ"),
        ("o", "ぉ"),
        ("ya", "ゃ"),
        ("yu", "ゅ"),
        ("yo", "ょ"),
        ("tu", "っ"),
        ("tsu", "っ"),
        ("wa", "ゎ"),
    ];
    for prefix in ["x", "l"] {
        for (r, k) in small_kana {
            map.insert(format!("{prefix}{r}"), k.to_string());
        }
    }
    map
}

fn romaji_map() -> &'static HashMap<String, String> {
    static MAP: OnceLock<HashMap<String, String>> = OnceLock::new();
    MAP.get_or_init(build_romaji_map)
}

pub fn roman_to_kana(input: &str, finish: bool) -> String {
    let map = romaji_map();
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::new();
    let mut idx = 0;
    while idx < chars.len() {
        let rest_chars = &chars[idx..];
        let lower: Vec<char> = rest_chars.iter().map(|c| c.to_ascii_lowercase()).collect();
        if lower.len() >= 2 && lower[0] == 'n' && lower[1] == '\'' {
            out.push('ん');
            idx += 2;
            continue;
        }
        if lower.len() >= 2 && lower[0] == 'n' && lower[1] == 'n' {
            out.push('ん');
            let third_is_vowel_or_y = lower
                .get(2)
                .is_some_and(|c| matches!(c, 'a' | 'i' | 'u' | 'e' | 'o' | 'y'));
            idx += if third_is_vowel_or_y { 1 } else { 2 };
            continue;
        }
        if lower[0] == 'n' {
            let next_ok = match lower.get(1) {
                Some(c) => !matches!(c, 'a' | 'i' | 'u' | 'e' | 'o' | 'y' | 'n'),
                None => true,
            };
            if next_ok && (lower.len() > 1 || finish) {
                out.push('ん');
                idx += 1;
                continue;
            }
        }
        if lower.len() >= 3 && lower[0] == 't' && lower[1] == 'c' && lower[2] == 'h' {
            out.push('っ');
            idx += 1;
            continue;
        }
        if lower.len() >= 2
            && lower[0] == lower[1]
            && lower[0].is_ascii_alphabetic()
            && !matches!(lower[0], 'a' | 'i' | 'u' | 'e' | 'o' | 'n')
        {
            out.push('っ');
            idx += 1;
            continue;
        }
        let mut found = false;
        let max_len = lower.len().min(4);
        for n in (1..=max_len).rev() {
            let candidate_key: String = lower[..n].iter().collect();
            if let Some(kana) = map.get(&candidate_key) {
                out.push_str(kana);
                idx += n;
                found = true;
                break;
            }
        }
        if !found {
            out.push(rest_chars[0]);
            idx += 1;
        }
    }
    out
}

#[derive(Clone, Debug, Default)]
pub struct PreeditBuffer {
    kana_prefix: String,
    roman_tail: String,
}

impl PreeditBuffer {
    pub fn from_kana(kana: String) -> Self {
        Self {
            kana_prefix: kana,
            roman_tail: String::new(),
        }
    }

    pub fn push_char(&mut self, ch: char) -> bool {
        if self.display_text().chars().count() >= 128 {
            return false;
        }
        self.roman_tail.push(ch);
        if self.roman_tail.eq_ignore_ascii_case("nn") {
            return true;
        }
        let converted = roman_to_kana(&self.roman_tail, false);
        let split_byte = converted
            .char_indices()
            .find(|&(_, c)| c.is_ascii())
            .map(|(i, _)| i)
            .unwrap_or(converted.len());
        self.kana_prefix.push_str(&converted[..split_byte]);
        self.roman_tail = converted[split_byte..].to_string();
        true
    }

    pub fn backspace(&mut self) -> bool {
        if self.roman_tail.eq_ignore_ascii_case("nn") {
            self.roman_tail.clear();
            true
        } else if !self.roman_tail.is_empty() {
            self.roman_tail.pop();
            true
        } else if !self.kana_prefix.is_empty() {
            self.kana_prefix.pop();
            true
        } else {
            false
        }
    }

    pub fn is_empty(&self) -> bool {
        self.kana_prefix.is_empty() && self.roman_tail.is_empty()
    }

    pub fn display_text(&self) -> String {
        let mut s = self.kana_prefix.clone();
        s.push_str(&roman_to_kana(&self.roman_tail, false));
        s
    }

    pub fn finish(&mut self) -> String {
        if !self.roman_tail.is_empty() {
            let tail = roman_to_kana(&self.roman_tail, true);
            self.kana_prefix.push_str(&tail);
            self.roman_tail.clear();
        }
        self.kana_prefix.clone()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PreeditSpan {
    pub text: String,
    pub focused: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PreeditView {
    pub visible: bool,
    pub text: String,
    pub cursor_chars: u32,
    pub spans: Vec<PreeditSpan>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LookupView {
    pub visible: bool,
    pub page_size: u32,
    pub cursor_pos: u32,
    pub candidates: Vec<String>,
    pub phase: String,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct IbusAction {
    pub context_id: String,
    pub composition_id: u64,
    pub handled: bool,
    pub commit_text: Option<String>,
    pub preedit: PreeditView,
    pub lookup: LookupView,
    pub poll_after_ms: Option<u32>,
}

#[derive(Clone, Debug)]
struct ConvertingState {
    reading: String,
    revision: u64,
    snapshot: Value,
    selected: usize,
    navigating: bool,
}

#[derive(Clone, Debug, Default)]
enum ContextMode {
    #[default]
    Idle,
    Composing(PreeditBuffer),
    Converting(ConvertingState),
}

#[derive(Clone, Debug, Default)]
struct ContextState {
    composition_id: u64,
    purpose_sensitive: bool,
    hint_private: bool,
    left_context: String,
    mode: ContextMode,
}

impl ContextState {
    fn append_context(&mut self, text: &str) {
        if self.purpose_sensitive || self.hint_private {
            return;
        }
        let mut combined: Vec<char> = self.left_context.chars().chain(text.chars()).collect();
        if combined.len() > 256 {
            combined.drain(..combined.len() - 256);
        }
        self.left_context = combined.into_iter().collect();
    }
}

pub struct IbusBridge {
    pub session: Session,
    contexts: HashMap<String, ContextState>,
    active_context: Option<String>,
}

fn is_romaji_starter(ch: char) -> bool {
    ch.is_ascii_alphabetic() || matches!(ch, '-' | ',' | '.' | '[' | ']')
}

fn is_romaji_continuation(ch: char) -> bool {
    is_romaji_starter(ch) || ch == '\''
}

fn keyval_to_char(keyval: u32) -> Option<char> {
    if (0x0021..=0x007e).contains(&keyval) {
        char::from_u32(keyval)
    } else {
        None
    }
}

impl IbusBridge {
    pub fn new(session: Session) -> Self {
        Self {
            session,
            contexts: HashMap::new(),
            active_context: None,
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
        let comp_id = self
            .contexts
            .get(context_id)
            .map(|c| c.composition_id)
            .unwrap_or(0);
        IbusAction {
            context_id: context_id.to_string(),
            composition_id: comp_id,
            handled,
            commit_text,
            preedit: PreeditView::default(),
            lookup: LookupView::default(),
            poll_after_ms: None,
        }
    }

    fn build_converting_action(
        context_id: &str,
        composition_id: u64,
        conv: &ConvertingState,
        commit_text: Option<String>,
    ) -> IbusAction {
        let candidates: Vec<String> = conv.snapshot["candidates"]
            .as_array()
            .map(|arr| {
                arr.iter()
                    .filter_map(|c| c["text"].as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default();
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
        let segs = conv.snapshot["segments"].as_array();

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
                    seg["candidates"]
                        .as_array()
                        .and_then(|c| c.get(selected))
                        .and_then(|c| c["text"].as_str())
                        .or_else(|| seg["selected_text"].as_str())
                        .unwrap_or("")
                        .to_string()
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
            commit_text,
            preedit: PreeditView {
                visible: !full_preedit.is_empty(),
                text: full_preedit,
                cursor_chars,
                spans,
            },
            lookup: LookupView {
                visible: !candidates.is_empty(),
                page_size: PAGE_SIZE as u32,
                cursor_pos: selected as u32,
                candidates,
                phase,
                detail,
            },
            poll_after_ms,
        }
    }

    fn build_composing_action(
        context_id: &str,
        composition_id: u64,
        buf: &PreeditBuffer,
        commit_text: Option<String>,
    ) -> IbusAction {
        let text = buf.display_text();
        let len = text.chars().count() as u32;
        IbusAction {
            context_id: context_id.to_string(),
            composition_id,
            handled: true,
            commit_text,
            preedit: PreeditView {
                visible: !text.is_empty(),
                text: text.clone(),
                cursor_chars: len,
                spans: if text.is_empty() {
                    Vec::new()
                } else {
                    vec![PreeditSpan {
                        text,
                        focused: true,
                    }]
                },
            },
            lookup: LookupView::default(),
            poll_after_ms: None,
        }
    }

    pub fn focus_in(&mut self, context_id: &str) -> IbusAction {
        self.ensure_active_context(context_id);
        let ctx = self.contexts.get(context_id).unwrap();
        match &ctx.mode {
            ContextMode::Idle => self.empty_action(context_id, true, None),
            ContextMode::Composing(buf) => {
                Self::build_composing_action(context_id, ctx.composition_id, buf, None)
            }
            ContextMode::Converting(conv) => {
                Self::build_converting_action(context_id, ctx.composition_id, conv, None)
            }
        }
    }

    pub fn focus_out(&mut self, context_id: &str) -> IbusAction {
        if let Some(ctx) = self.contexts.get_mut(context_id) {
            if matches!(ctx.mode, ContextMode::Converting(_)) {
                self.session.cancel();
            }
            ctx.mode = ContextMode::Idle;
            if ctx.purpose_sensitive {
                ctx.left_context.clear();
            }
        }
        if self.active_context.as_deref() == Some(context_id) {
            self.active_context = None;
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
        }
        self.empty_action(context_id, true, None)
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
            ctx.composition_id = ctx.composition_id.wrapping_add(1);
            ctx.mode = ContextMode::Idle;
        }
        self.empty_action(context_id, true, None)
    }

    pub fn poll(&mut self, context_id: &str) -> Result<IbusAction, String> {
        if self.active_context.as_deref() != Some(context_id) {
            return Ok(self.empty_action(context_id, false, None));
        }
        let Some(ctx) = self.contexts.get_mut(context_id) else {
            return Ok(self.empty_action(context_id, false, None));
        };
        let comp_id = ctx.composition_id;
        let ContextMode::Converting(conv) = &mut ctx.mode else {
            return Ok(self.empty_action(context_id, false, None));
        };
        if conv.navigating {
            return Ok(Self::build_converting_action(
                context_id, comp_id, conv, None,
            ));
        }
        let latest = self.session.poll(conv.revision)?;
        conv.snapshot = latest;
        Ok(Self::build_converting_action(
            context_id, comp_id, conv, None,
        ))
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
        let ContextMode::Converting(conv) = &ctx.mode else {
            return Ok(self.empty_action(context_id, false, None));
        };
        let page = conv.selected / PAGE_SIZE;
        let idx = page * PAGE_SIZE + page_index;
        let Some(text) = conv.snapshot["candidates"]
            .as_array()
            .and_then(|a| a.get(idx))
            .and_then(|c| c["text"].as_str())
            .map(str::to_owned)
        else {
            return Ok(self.empty_action(context_id, false, None));
        };
        let rev = conv.revision;
        let committed = self.session.commit(rev, &text)?["text"]
            .as_str()
            .unwrap_or(&text)
            .to_string();
        let ctx = self.contexts.get_mut(context_id).unwrap();
        ctx.append_context(&committed);
        ctx.mode = ContextMode::Idle;
        Ok(self.empty_action(context_id, true, Some(committed)))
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
        let total = conv.snapshot["candidates"]
            .as_array()
            .map_or(0, |a| a.len());
        if total == 0 {
            return self.empty_action(context_id, false, None);
        }
        conv.navigating = true;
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
        let total = conv.snapshot["candidates"]
            .as_array()
            .map_or(0, |a| a.len());
        if total == 0 {
            return self.empty_action(context_id, false, None);
        }
        conv.navigating = true;
        conv.selected = (conv.selected as isize + delta).rem_euclid(total as isize) as usize;
        Self::build_converting_action(context_id, comp_id, conv, None)
    }

    pub fn process_key_event(
        &mut self,
        context_id: &str,
        keyval: u32,
        _keycode: u32,
        state: u32,
    ) -> Result<IbusAction, String> {
        if (state & IBUS_RELEASE_MASK) != 0 {
            return Ok(self.empty_action(context_id, false, None));
        }
        if (state & (IBUS_CONTROL_MASK | IBUS_MOD1_MASK | IBUS_SUPER_MASK | IBUS_META_MASK)) != 0 {
            return Ok(self.empty_action(context_id, false, None));
        }
        self.ensure_active_context(context_id);
        if self.contexts.get(context_id).unwrap().purpose_sensitive {
            return Ok(self.empty_action(context_id, false, None));
        }

        let current_mode = self.contexts.get(context_id).unwrap().mode.clone();
        match current_mode {
            ContextMode::Idle => {
                if let Some(ch) = keyval_to_char(keyval).filter(|&c| is_romaji_starter(c)) {
                    let ctx = self.contexts.get_mut(context_id).unwrap();
                    ctx.composition_id = ctx.composition_id.wrapping_add(1);
                    let mut buf = PreeditBuffer::default();
                    buf.push_char(ch);
                    let action =
                        Self::build_composing_action(context_id, ctx.composition_id, &buf, None);
                    ctx.mode = ContextMode::Composing(buf);
                    return Ok(action);
                }
                Ok(self.empty_action(context_id, false, None))
            }
            ContextMode::Composing(mut buf) => match keyval {
                IBUS_KEY_ESCAPE => {
                    let ctx = self.contexts.get_mut(context_id).unwrap();
                    ctx.mode = ContextMode::Idle;
                    Ok(self.empty_action(context_id, true, None))
                }
                IBUS_KEY_BACKSPACE => {
                    buf.backspace();
                    let ctx = self.contexts.get_mut(context_id).unwrap();
                    if buf.is_empty() {
                        ctx.mode = ContextMode::Idle;
                        Ok(self.empty_action(context_id, true, None))
                    } else {
                        let action = Self::build_composing_action(
                            context_id,
                            ctx.composition_id,
                            &buf,
                            None,
                        );
                        ctx.mode = ContextMode::Composing(buf);
                        Ok(action)
                    }
                }
                IBUS_KEY_RETURN | IBUS_KEY_KP_ENTER => {
                    let committed = buf.finish();
                    let ctx = self.contexts.get_mut(context_id).unwrap();
                    ctx.append_context(&committed);
                    ctx.mode = ContextMode::Idle;
                    Ok(self.empty_action(context_id, true, Some(committed)))
                }
                IBUS_KEY_SPACE | IBUS_KEY_HENKAN | IBUS_KEY_DOWN | IBUS_KEY_KP_DOWN => {
                    let reading = buf.finish();
                    if reading.trim().is_empty() {
                        let ctx = self.contexts.get_mut(context_id).unwrap();
                        ctx.mode = ContextMode::Idle;
                        return Ok(self.empty_action(context_id, true, None));
                    }
                    let (left_context, private, comp_id) = {
                        let ctx = self.contexts.get(context_id).unwrap();
                        (
                            ctx.left_context.clone(),
                            ctx.hint_private,
                            ctx.composition_id,
                        )
                    };
                    let snapshot = self.session.submit(Request {
                        reading: reading.clone(),
                        context: left_context,
                        kind: InputKind::Normal,
                        private,
                    })?;
                    let revision = snapshot["revision"].as_u64().unwrap_or(0);
                    let conv = ConvertingState {
                        reading,
                        revision,
                        snapshot,
                        selected: 0,
                        navigating: false,
                    };
                    let action = Self::build_converting_action(context_id, comp_id, &conv, None);
                    self.contexts.get_mut(context_id).unwrap().mode = ContextMode::Converting(conv);
                    Ok(action)
                }
                _ => {
                    if let Some(ch) = keyval_to_char(keyval).filter(|&c| is_romaji_continuation(c))
                    {
                        buf.push_char(ch);
                        let ctx = self.contexts.get_mut(context_id).unwrap();
                        let action = Self::build_composing_action(
                            context_id,
                            ctx.composition_id,
                            &buf,
                            None,
                        );
                        ctx.mode = ContextMode::Composing(buf);
                        return Ok(action);
                    }
                    if matches!(
                        keyval,
                        IBUS_KEY_LEFT
                            | IBUS_KEY_RIGHT
                            | IBUS_KEY_UP
                            | IBUS_KEY_HOME
                            | IBUS_KEY_END
                            | IBUS_KEY_TAB
                            | IBUS_KEY_PAGE_UP
                            | IBUS_KEY_PAGE_DOWN
                    ) {
                        let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                        return Ok(Self::build_composing_action(
                            context_id, comp_id, &buf, None,
                        ));
                    }
                    Ok(self.empty_action(context_id, false, None))
                }
            },
            ContextMode::Converting(conv) => match keyval {
                IBUS_KEY_ESCAPE | IBUS_KEY_BACKSPACE => {
                    self.session.cancel();
                    let buf = PreeditBuffer::from_kana(conv.reading);
                    let ctx = self.contexts.get_mut(context_id).unwrap();
                    let action =
                        Self::build_composing_action(context_id, ctx.composition_id, &buf, None);
                    ctx.mode = ContextMode::Composing(buf);
                    Ok(action)
                }
                IBUS_KEY_SPACE | IBUS_KEY_DOWN | IBUS_KEY_KP_DOWN => {
                    Ok(self.cursor_step(context_id, 1))
                }
                IBUS_KEY_UP | IBUS_KEY_KP_UP => Ok(self.cursor_step(context_id, -1)),
                IBUS_KEY_PAGE_DOWN => Ok(self.page_step(context_id, 1)),
                IBUS_KEY_PAGE_UP => Ok(self.page_step(context_id, -1)),
                IBUS_KEY_LEFT | IBUS_KEY_RIGHT => {
                    let is_left = keyval == IBUS_KEY_LEFT;
                    let focused = conv.snapshot["focused_segment"].as_u64().unwrap_or(0) as usize;
                    let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                    if (state & IBUS_SHIFT_MASK) != 0 {
                        let delta = if is_left { -1 } else { 1 };
                        let next_snap =
                            self.session.resize_segment(conv.revision, focused, delta)?;
                        let next_rev = next_snap["revision"].as_u64().unwrap_or(conv.revision);
                        let selected = next_snap["selected_index"].as_u64().unwrap_or(0) as usize;
                        let new_conv = ConvertingState {
                            reading: conv.reading,
                            revision: next_rev,
                            snapshot: next_snap,
                            selected,
                            navigating: true,
                        };
                        let action =
                            Self::build_converting_action(context_id, comp_id, &new_conv, None);
                        self.contexts.get_mut(context_id).unwrap().mode =
                            ContextMode::Converting(new_conv);
                        return Ok(action);
                    }
                    let seg_len = conv.snapshot["segments"]
                        .as_array()
                        .map_or(0, |arr| arr.len());
                    if seg_len <= 1 {
                        return Ok(Self::build_converting_action(
                            context_id, comp_id, &conv, None,
                        ));
                    }
                    let step = if is_left { -1isize } else { 1isize };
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
                        revision: next_rev,
                        snapshot: next_snap,
                        selected,
                        navigating: true,
                    };
                    let action =
                        Self::build_converting_action(context_id, comp_id, &new_conv, None);
                    self.contexts.get_mut(context_id).unwrap().mode =
                        ContextMode::Converting(new_conv);
                    Ok(action)
                }
                0x0031..=0x0038 => {
                    let page_idx = (keyval - 0x0031) as usize;
                    self.candidate_clicked(context_id, page_idx)
                }
                IBUS_KEY_RETURN | IBUS_KEY_KP_ENTER => {
                    let selected_text = conv.snapshot["candidates"]
                        .as_array()
                        .and_then(|a| a.get(conv.selected).or_else(|| a.first()))
                        .and_then(|c| c["text"].as_str())
                        .unwrap_or(&conv.reading)
                        .to_string();
                    let committed = self.session.commit(conv.revision, &selected_text)?["text"]
                        .as_str()
                        .unwrap_or(&selected_text)
                        .to_string();
                    let ctx = self.contexts.get_mut(context_id).unwrap();
                    ctx.append_context(&committed);
                    ctx.mode = ContextMode::Idle;
                    Ok(self.empty_action(context_id, true, Some(committed)))
                }
                _ => {
                    if let Some(ch) = keyval_to_char(keyval).filter(|&c| is_romaji_starter(c)) {
                        let selected_text = conv.snapshot["candidates"]
                            .as_array()
                            .and_then(|a| a.get(conv.selected).or_else(|| a.first()))
                            .and_then(|c| c["text"].as_str())
                            .unwrap_or(&conv.reading)
                            .to_string();
                        let committed = self.session.commit(conv.revision, &selected_text)?["text"]
                            .as_str()
                            .unwrap_or(&selected_text)
                            .to_string();
                        let ctx = self.contexts.get_mut(context_id).unwrap();
                        ctx.append_context(&committed);
                        ctx.composition_id = ctx.composition_id.wrapping_add(1);
                        let mut buf = PreeditBuffer::default();
                        buf.push_char(ch);
                        let action = Self::build_composing_action(
                            context_id,
                            ctx.composition_id,
                            &buf,
                            Some(committed),
                        );
                        ctx.mode = ContextMode::Composing(buf);
                        return Ok(action);
                    }
                    let comp_id = self.contexts.get(context_id).unwrap().composition_id;
                    Ok(Self::build_converting_action(
                        context_id, comp_id, &conv, None,
                    ))
                }
            },
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum StdioCommand {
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
    History {
        enabled: bool,
    },
    Status,
    Shutdown,
}

fn default_context_id() -> String {
    "default".to_string()
}

pub fn run_stdio(session: Session) -> Result<(), String> {
    let mut bridge = IbusBridge::new(session);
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
        let cmd: StdioCommand =
            serde_json::from_str(text).map_err(|e| format!("invalid ibus-stdio command: {e}"))?;
        let response = match cmd {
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
            } => {
                serde_json::to_value(bridge.set_content_type(&context_id, purpose, hints)).unwrap()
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
            StdioCommand::History { enabled } => {
                bridge.session.engine.set_history(enabled);
                json!({
                    "type": "history",
                    "enabled": bridge.session.engine.history_enabled(),
                    "entries": bridge.session.engine.history_len(),
                })
            }
            StdioCommand::Status => bridge.session.status(),
            StdioCommand::Shutdown => {
                writeln!(stdout, "{}", json!({"type": "shutdown"})).map_err(|e| e.to_string())?;
                stdout.flush().map_err(|e| e.to_string())?;
                return Ok(());
            }
        };
        writeln!(stdout, "{response}").map_err(|e| e.to_string())?;
        stdout.flush().map_err(|e| e.to_string())?;
    }
}

pub fn component_xml(exec_command: &str) -> String {
    let escaped = exec_command
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<component>
  <name>org.freedesktop.IBus.KaeruIme</name>
  <description>Kaeru Japanese AI IME Prototype</description>
  <exec>{escaped}</exec>
  <version>0.1.0</version>
  <author>Kaeru Prototype</author>
  <license>BSD-3-Clause</license>
  <homepage>https://127.0.0.1</homepage>
  <textdomain>kaeru-ime</textdomain>
  <engines>
    <engine>
      <name>kaeru-ime</name>
      <language>ja</language>
      <license>BSD-3-Clause</license>
      <author>Kaeru Prototype</author>
      <icon>input-keyboard</icon>
      <layout>default</layout>
      <longname>Kaeru Japanese IME (Prototype)</longname>
      <description>Local Rust + Mozc + Resident AI Japanese IME Prototype</description>
      <rank>0</rank>
    </engine>
  </engines>
</component>
"#
    )
}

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
    ibus_engine_new: unsafe extern "C" fn(*const c_char, *const c_char, *mut c_void) -> *mut c_void,
    ibus_text_new_from_string: unsafe extern "C" fn(*const c_char) -> *mut c_void,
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
    ibus_lookup_table_new: unsafe extern "C" fn(c_uint, c_uint, c_int, c_int) -> *mut c_void,
    ibus_lookup_table_append_candidate: unsafe extern "C" fn(*mut c_void, *mut c_void),
    ibus_engine_update_lookup_table: unsafe extern "C" fn(*mut c_void, *mut c_void, c_int),
    ibus_engine_hide_lookup_table: unsafe extern "C" fn(*mut c_void),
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
        ibus_lookup_table_new: load_sym(ibus, "ibus_lookup_table_new")?,
        ibus_lookup_table_append_candidate: load_sym(ibus, "ibus_lookup_table_append_candidate")?,
        ibus_engine_update_lookup_table: load_sym(ibus, "ibus_engine_update_lookup_table")?,
        ibus_engine_hide_lookup_table: load_sym(ibus, "ibus_engine_hide_lookup_table")?,
        g_signal_connect_data: load_sym(gobj, "g_signal_connect_data")?,
        g_signal_stop_emission_by_name: load_sym(gobj, "g_signal_stop_emission_by_name")?,
        g_timeout_add: load_sym(glib, "g_timeout_add")?,
    })
}

struct NativeDaemonState {
    ffi: IbusFfi,
    connection: usize,
    engine_seq: u64,
    bridge: IbusBridge,
}

static NATIVE_STATE: OnceLock<Mutex<NativeDaemonState>> = OnceLock::new();

fn context_id_for_engine(engine: *mut c_void) -> String {
    format!("engine-{:x}", engine as usize)
}

unsafe fn apply_action_to_engine(ffi: &IbusFfi, engine: *mut c_void, action: &IbusAction) {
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
            let total_chars = action.preedit.text.chars().count() as c_uint;
            // IBUS_ATTR_UNDERLINE_SINGLE = 1, IBUS_ATTR_UNDERLINE_DOUBLE = 2
            let base_ul = (ffi.ibus_attr_underline_new)(1, 0, total_chars);
            (ffi.ibus_attr_list_append)(attrs, base_ul);
            let mut offset = 0u32;
            for span in &action.preedit.spans {
                let len = span.text.chars().count() as u32;
                if span.focused && len > 0 {
                    let ul = (ffi.ibus_attr_underline_new)(2, offset, offset + len);
                    let bg = (ffi.ibus_attr_background_new)(0x00eaf2e8, offset, offset + len);
                    let fg = (ffi.ibus_attr_foreground_new)(0x00245438, offset, offset + len);
                    (ffi.ibus_attr_list_append)(attrs, ul);
                    (ffi.ibus_attr_list_append)(attrs, bg);
                    (ffi.ibus_attr_list_append)(attrs, fg);
                }
                offset += len;
            }
            (ffi.ibus_text_set_attributes)(txt, attrs);
            // mode 1 = IBUS_ENGINE_PREEDIT_COMMIT
            (ffi.ibus_engine_update_preedit_text_with_mode)(
                engine,
                txt,
                action.preedit.cursor_chars,
                1,
                1,
            );
        }
    } else {
        (ffi.ibus_engine_hide_preedit_text)(engine);
    }

    if action.lookup.visible && !action.lookup.candidates.is_empty() {
        let tbl =
            (ffi.ibus_lookup_table_new)(action.lookup.page_size, action.lookup.cursor_pos, 1, 1);
        for cand in &action.lookup.candidates {
            if let Ok(c_str) = CString::new(cand.as_str()) {
                let txt = (ffi.ibus_text_new_from_string)(c_str.as_ptr());
                (ffi.ibus_lookup_table_append_candidate)(tbl, txt);
            }
        }
        (ffi.ibus_engine_update_lookup_table)(engine, tbl, 1);
    } else {
        (ffi.ibus_engine_hide_lookup_table)(engine);
    }

    if let Some(ms) = action.poll_after_ms {
        (ffi.g_timeout_add)(ms, on_poll_timeout as *mut c_void, engine);
    }
}

unsafe extern "C" fn on_poll_timeout(user_data: *mut c_void) -> c_int {
    let engine = user_data;
    let ctx_id = context_id_for_engine(engine);
    if let Some(lock) = NATIVE_STATE.get() {
        if let Ok(mut st) = lock.lock() {
            if let Ok(action) = st.bridge.poll(&ctx_id) {
                if action.handled {
                    apply_action_to_engine(&st.ffi, engine, &action);
                }
            }
        }
    }
    0 // G_SOURCE_REMOVE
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
    match st.bridge.process_key_event(&ctx_id, keyval, keycode, state) {
        Ok(action) => {
            (st.ffi.g_signal_stop_emission_by_name)(engine, c"process-key-event".as_ptr());
            if action.handled {
                apply_action_to_engine(&st.ffi, engine, &action);
                1
            } else {
                0
            }
        }
        Err(_) => 0,
    }
}

unsafe extern "C" fn on_focus_in(engine: *mut c_void, _user_data: *mut c_void) {
    let ctx_id = context_id_for_engine(engine);
    if let Some(lock) = NATIVE_STATE.get() {
        if let Ok(mut st) = lock.lock() {
            let action = st.bridge.focus_in(&ctx_id);
            apply_action_to_engine(&st.ffi, engine, &action);
        }
    }
}

unsafe extern "C" fn on_focus_out(engine: *mut c_void, _user_data: *mut c_void) {
    let ctx_id = context_id_for_engine(engine);
    if let Some(lock) = NATIVE_STATE.get() {
        if let Ok(mut st) = lock.lock() {
            let action = st.bridge.focus_out(&ctx_id);
            apply_action_to_engine(&st.ffi, engine, &action);
        }
    }
}

unsafe extern "C" fn on_reset(engine: *mut c_void, _user_data: *mut c_void) {
    let ctx_id = context_id_for_engine(engine);
    if let Some(lock) = NATIVE_STATE.get() {
        if let Ok(mut st) = lock.lock() {
            let action = st.bridge.reset(&ctx_id);
            apply_action_to_engine(&st.ffi, engine, &action);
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
            apply_action_to_engine(&st.ffi, engine, &action);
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
                    apply_action_to_engine(&st.ffi, engine, &action);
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
                apply_action_to_engine(&st.ffi, engine, &action);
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
                apply_action_to_engine(&st.ffi, engine, &action);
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
                apply_action_to_engine(&st.ffi, engine, &action);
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
                apply_action_to_engine(&st.ffi, engine, &action);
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
    (st.ffi.g_signal_stop_emission_by_name)(factory, c"create-engine".as_ptr());
    eng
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
            bridge: IbusBridge::new(session),
        }));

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
            c"Kaeru Japanese AI IME Prototype".as_ptr(),
            c"0.1.0".as_ptr(),
            c"BSD-3-Clause".as_ptr(),
            c"Kaeru Prototype".as_ptr(),
            c"https://127.0.0.1".as_ptr(),
            c"kaeru-ime".as_ptr(),
            c"kaeru-ime".as_ptr(),
        );
        let desc = desc_new(
            c"kaeru-ime".as_ptr(),
            c"Kaeru Japanese IME (Prototype)".as_ptr(),
            c"Local Rust + Mozc + Resident AI Japanese IME Prototype".as_ptr(),
            c"ja".as_ptr(),
            c"BSD-3-Clause".as_ptr(),
            c"Kaeru Prototype".as_ptr(),
            c"input-keyboard".as_ptr(),
            c"default".as_ptr(),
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
        assert_eq!(roman_to_kana("konnichiha", true), "こんにちは");
        assert_eq!(roman_to_kana("kitte", true), "きって");
        assert_eq!(roman_to_kana("matcha", true), "まっちゃ");
        assert_eq!(roman_to_kana("kan", false), "かn");
        assert_eq!(roman_to_kana("kan", true), "かん");
        assert_eq!(roman_to_kana("kan'i", false), "かんい");
        assert_eq!(roman_to_kana("kanna", false), "かんな");

        // Incremental key-by-key typing through PreeditBuffer must preserve pending 'n' across "nn"
        for (input, expected) in [
            ("konnichiha", "こんにちは"),
            ("kanna", "かんな"),
            ("annai", "あんない"),
            ("sannka", "さんか"),
            ("tann", "たん"),
        ] {
            let mut buf = PreeditBuffer::default();
            for ch in input.chars() {
                assert!(buf.push_char(ch));
            }
            assert_eq!(buf.finish(), expected, "incremental failure for {input}");
        }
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

        // Press Space to convert
        let conv = bridge
            .process_key_event("win-1", IBUS_KEY_SPACE, 0, 0)
            .unwrap();
        assert!(conv.lookup.visible);
        assert_eq!(conv.preedit.text, "今日は晴れ");
        assert_eq!(conv.preedit.spans.len(), 2);
        assert!(conv.preedit.spans[0].focused);

        // Press Right to focus segment 1 ("はれ"), then Down to pick 2nd candidate ("晴")
        let seg1 = bridge
            .process_key_event("win-1", IBUS_KEY_RIGHT, 0, 0)
            .unwrap();
        assert!(!seg1.preedit.spans[0].focused);
        assert!(seg1.preedit.spans[1].focused);

        let alt = bridge
            .process_key_event("win-1", IBUS_KEY_DOWN, 0, 0)
            .unwrap();
        assert_eq!(alt.preedit.text, "今日ははれ");

        // Press Shift+Left on segment 0 after moving back to segment 0
        let _seg0 = bridge
            .process_key_event("win-1", IBUS_KEY_LEFT, 0, 0)
            .unwrap();
        let resized = bridge
            .process_key_event("win-1", IBUS_KEY_LEFT, 0, IBUS_SHIFT_MASK)
            .unwrap();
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
}
