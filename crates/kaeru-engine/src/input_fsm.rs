//! OS-agnostic Input Session Finite State Machine (`InputKeyFsm`), `PreeditBuffer`,
//! sticky live-conversion preview composer, and Japanese kana/width transforms.
//!
//! Shared across Linux (IBus), Windows (TSF / local server), and macOS (IMK) so every OS
//! frontend only needs a thin ~20-line OS-key-to-`ImeKey` mapper while inheriting identical
//! romaji provenance tracking, keybindings, and state transitions.
use crate::romaji::{roman_to_kana, single_kana_keys, tokenize_romaji};
use crate::typo::{normalize_hiragana, to_katakana};
use serde::{Deserialize, Serialize};

/// Kana / ASCII width transformation triggered by `Ctrl+U/I/O/P/T` (or `F6..=F10`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KanaTransform {
    /// Hiragana (`Ctrl+U` / `F6`)
    Hiragana,
    /// Full-width Katakana (`Ctrl+I` / `F7`)
    Katakana,
    /// Half-width Katakana (`Ctrl+O` / `F8`)
    HalfwidthKatakana,
    /// Full-width ASCII (`Ctrl+P` / `F9`)
    FullwidthAscii,
    /// Half-width ASCII (`Ctrl+T` / `F10`)
    HalfwidthAscii,
}

/// Converts ASCII printable characters (`0x20..=0x7E`) to full-width Unicode equivalents.
pub fn to_fullwidth_ascii(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            ' ' => '\u{3000}',
            '!'..='~' => char::from_u32(c as u32 + 0xFEE0).unwrap_or(c),
            _ => c,
        })
        .collect()
}

/// Converts Hiragana/Katakana text to JIS X 0201 half-width Katakana (`ｱｲｳ...`).
pub fn to_halfwidth_katakana(s: &str) -> String {
    let kata = to_katakana(&normalize_hiragana(s));
    let mut out = String::new();
    for ch in kata.chars() {
        let mapped = match ch {
            'ァ' => "ｧ",
            'ィ' => "ｨ",
            'ゥ' => "ｩ",
            'ェ' => "ｪ",
            'ォ' => "ｫ",
            'ャ' => "ｬ",
            'ュ' => "ｭ",
            'ョ' => "ｮ",
            'ッ' => "ｯ",
            'ー' => "ｰ",
            'ア' => "ｱ",
            'イ' => "ｲ",
            'ウ' => "ｳ",
            'エ' => "ｴ",
            'オ' => "ｵ",
            'カ' => "ｶ",
            'キ' => "ｷ",
            'ク' => "ｸ",
            'ケ' => "ｹ",
            'コ' => "ｺ",
            'サ' => "ｻ",
            'シ' => "ｼ",
            'ス' => "ｽ",
            'セ' => "ｾ",
            'ソ' => "ｿ",
            'タ' => "ﾀ",
            'チ' => "ﾁ",
            'ツ' => "ﾂ",
            'テ' => "ﾃ",
            'ト' => "ﾄ",
            'ナ' => "ﾅ",
            'ニ' => "ﾆ",
            'ヌ' => "ﾇ",
            'ネ' => "ﾈ",
            'ノ' => "ﾉ",
            'ハ' => "ﾊ",
            'ヒ' => "ﾋ",
            'フ' => "ﾌ",
            'ヘ' => "ﾍ",
            'ホ' => "ﾎ",
            'マ' => "ﾏ",
            'ミ' => "ﾐ",
            'ム' => "ﾑ",
            'メ' => "ﾒ",
            'モ' => "ﾓ",
            'ヤ' => "ﾔ",
            'ユ' => "ﾕ",
            'ヨ' => "ﾖ",
            'ラ' => "ﾗ",
            'リ' => "ﾘ",
            'ル' => "ﾙ",
            'レ' => "ﾚ",
            'ロ' => "ﾛ",
            'ワ' => "ﾜ",
            'ヲ' => "ｦ",
            'ン' => "ﾝ",
            'ガ' => "ｶﾞ",
            'ギ' => "ｷﾞ",
            'グ' => "ｸﾞ",
            'ゲ' => "ｹﾞ",
            'ゴ' => "ｺﾞ",
            'ザ' => "ｻﾞ",
            'ジ' => "ｼﾞ",
            'ズ' => "ｽﾞ",
            'ゼ' => "ｾﾞ",
            'ゾ' => "ｿﾞ",
            'ダ' => "ﾀﾞ",
            'ヂ' => "ﾁﾞ",
            'ヅ' => "ﾂﾞ",
            'デ' => "ﾃﾞ",
            'ド' => "ﾄﾞ",
            'バ' => "ﾊﾞ",
            'ビ' => "ﾋﾞ",
            'ブ' => "ﾌﾞ",
            'ベ' => "ﾍﾞ",
            'ボ' => "ﾎﾞ",
            'パ' => "ﾊﾟ",
            'ピ' => "ﾋﾟ",
            'プ' => "ﾌﾟ",
            'ペ' => "ﾍﾟ",
            'ポ' => "ﾎﾟ",
            'ヴ' => "ｳﾞ",
            '、' => "､",
            '。' => "｡",
            '「' => "｢",
            '」' => "｣",
            '・' => "･",
            _ => {
                out.push(ch);
                continue;
            }
        };
        out.push_str(mapped);
    }
    out
}

/// Applies `KanaTransform` to `(reading, raw_ascii)`.
pub fn apply_kana_transform(tf: KanaTransform, reading: &str, raw_ascii: &str) -> String {
    let ascii = if raw_ascii.is_empty() {
        reading
    } else {
        raw_ascii
    };
    match tf {
        KanaTransform::Hiragana => normalize_hiragana(reading),
        KanaTransform::Katakana => to_katakana(&normalize_hiragana(reading)),
        KanaTransform::HalfwidthKatakana => to_halfwidth_katakana(reading),
        KanaTransform::FullwidthAscii => to_fullwidth_ascii(ascii),
        KanaTransform::HalfwidthAscii => ascii
            .chars()
            .map(crate::reading_cursor::normalize_width)
            .collect(),
    }
}

/// One key span per displayed character, in text order on both sides of the cursor.
/// The second kana of a digraph shares the first span (zero bytes) until edited.
#[derive(Clone, Debug, Default)]
pub struct PreeditBuffer {
    kana_prefix: String,
    roman_tail: String,
    after_cursor: String,
    raw_ascii: String,
    key_widths: Vec<u8>,
}

impl PreeditBuffer {
    pub fn from_kana(kana: String) -> Self {
        Self {
            kana_prefix: kana,
            ..Self::default()
        }
    }

    pub fn from_raw_ascii(raw: String) -> Self {
        Self {
            kana_prefix: raw.clone(),
            key_widths: raw.chars().map(|c| c.len_utf8() as u8).collect(),
            raw_ascii: raw,
            ..Self::default()
        }
    }

    fn split_at_char(&mut self, pos: usize) -> usize {
        let offset = self.key_widths[..pos].iter().map(|&n| usize::from(n)).sum();
        if self.key_widths.get(pos) != Some(&0) {
            return offset;
        }
        let text = self.display_text();
        let mut pair = text.chars().skip(pos - 1);
        let left = single_kana_keys(pair.next().unwrap());
        let right = single_kana_keys(pair.next().unwrap());
        let start = offset - usize::from(self.key_widths[pos - 1]);
        self.raw_ascii
            .replace_range(start..offset, &format!("{left}{right}"));
        self.key_widths[pos - 1] = left.len() as u8;
        self.key_widths[pos] = right.len() as u8;
        start + left.len()
    }

    fn insert_key(&mut self, ch: char) {
        // A restored reading has no keystrokes. Never present a new suffix as the whole input.
        if self.raw_ascii.is_empty() && !self.is_empty() {
            return;
        }
        let pos = self.key_widths.len() - self.after_cursor.chars().count();
        let offset = if self.after_cursor.is_empty() {
            self.raw_ascii.len()
        } else {
            self.split_at_char(pos)
        };
        self.raw_ascii.insert(offset, ch);
        self.key_widths.insert(pos, ch.len_utf8() as u8);
    }

    fn remove_keys(&mut self, pos: usize) {
        if self.raw_ascii.is_empty() {
            return;
        }
        let start = self.split_at_char(pos);
        let end = self.split_at_char(pos + 1);
        self.raw_ascii.replace_range(start..end, "");
        self.key_widths.remove(pos);
    }

    pub fn push_raw_ascii(&mut self, ch: char) -> bool {
        if self.display_text().chars().count() >= 256 {
            return false;
        }
        self.insert_key(ch);
        self.flush_tail_for_cursor();
        self.kana_prefix.push(ch);
        true
    }

    pub fn current_ascii_word_before_cursor(&self) -> &str {
        let start = self
            .kana_prefix
            .rfind(char::is_whitespace)
            .map(|i| i + self.kana_prefix[i..].chars().next().map_or(1, char::len_utf8))
            .unwrap_or(0);
        &self.kana_prefix[start..]
    }

    pub fn ascii_prefix_before_current_word(&self) -> &str {
        let word = self.current_ascii_word_before_cursor();
        let prefix_len = self.kana_prefix.len().saturating_sub(word.len());
        &self.kana_prefix[..prefix_len]
    }

    pub fn replace_current_word_before_cursor(&mut self, replacement: &str) {
        let prefix_len = self.ascii_prefix_before_current_word().len();
        self.kana_prefix.truncate(prefix_len);
        self.kana_prefix.push_str(replacement);
        self.roman_tail.clear();
        self.raw_ascii = self.display_text();
        self.key_widths = self.raw_ascii.chars().map(|c| c.len_utf8() as u8).collect();
    }

    pub fn raw_ascii(&self) -> &str {
        &self.raw_ascii
    }

    /// Switching the whole buffer to literal text must not move an interior cursor.
    pub fn try_auto_ascii(&mut self) -> bool {
        if !self.after_cursor.is_empty() || !is_auto_ascii_trigger(&self.raw_ascii) {
            return false;
        }
        *self = Self::from_raw_ascii(std::mem::take(&mut self.raw_ascii));
        true
    }

    pub fn push_char(&mut self, ch: char) -> bool {
        if self.display_text().chars().count() >= 256 {
            return false;
        }
        self.insert_key(ch);
        self.roman_tail.push(ch);
        let mut pos = self.kana_prefix.chars().count();
        let mut converted = String::new();
        for token in tokenize_romaji(&self.roman_tail, false) {
            let count = token.kana.chars().count();
            // Previously resolved kana in a mixed tail (e.g. tyぽ) already have their spans.
            if !self.raw_ascii.is_empty() && token.raw.is_ascii() && token.raw.len() > 1 {
                let keys = token.raw.len();
                self.key_widths
                    .splice(pos..pos + keys, [keys as u8, 0].into_iter().take(count));
            }
            pos += count;
            converted.push_str(&token.kana);
        }
        let split_byte = converted
            .find(|c: char| c.is_ascii())
            .unwrap_or(converted.len());
        self.kana_prefix.push_str(&converted[..split_byte]);
        self.roman_tail = converted[split_byte..].to_string();
        true
    }

    pub fn backspace(&mut self) -> bool {
        let Some(pos) = self.cursor_char_pos().checked_sub(1) else {
            return false;
        };
        self.remove_keys(pos);
        self.roman_tail.pop().or_else(|| self.kana_prefix.pop());
        true
    }

    /// Deletes the character immediately after the inline cursor (`Delete` key).
    pub fn delete(&mut self) -> bool {
        if self.after_cursor.is_empty() {
            return false;
        }
        self.remove_keys(self.cursor_char_pos());
        self.after_cursor.remove(0);
        true
    }

    fn flush_tail_for_cursor(&mut self) {
        if !self.roman_tail.is_empty() {
            let converted = roman_to_kana(&self.roman_tail, false);
            self.kana_prefix.push_str(&converted);
            self.roman_tail.clear();
        }
    }

    /// Moves the inline cursor left (`delta < 0`) or right (`delta > 0`) by 1 char steps.
    pub fn move_cursor(&mut self, delta: isize) -> bool {
        if delta < 0 {
            self.flush_tail_for_cursor();
            let mut moved = false;
            for _ in 0..delta.unsigned_abs() {
                if let Some(ch) = self.kana_prefix.pop() {
                    self.after_cursor.insert(0, ch);
                    moved = true;
                } else {
                    break;
                }
            }
            moved
        } else if delta > 0 {
            if self.after_cursor.is_empty() {
                return false;
            }
            self.flush_tail_for_cursor();
            let mut moved = false;
            for _ in 0..delta.unsigned_abs() {
                let mut chars = self.after_cursor.chars();
                if let Some(ch) = chars.next() {
                    self.kana_prefix.push(ch);
                    self.after_cursor = chars.as_str().to_string();
                    moved = true;
                } else {
                    break;
                }
            }
            moved
        } else {
            false
        }
    }

    pub fn move_home(&mut self) -> bool {
        self.flush_tail_for_cursor();
        if self.kana_prefix.is_empty() {
            return false;
        }
        let mut combined = std::mem::take(&mut self.kana_prefix);
        combined.push_str(&self.after_cursor);
        self.after_cursor = combined;
        true
    }

    pub fn move_end(&mut self) -> bool {
        if self.after_cursor.is_empty() {
            return false;
        }
        self.flush_tail_for_cursor();
        self.kana_prefix.push_str(&self.after_cursor);
        self.after_cursor.clear();
        true
    }

    /// Cursor offset in Unicode scalar characters within `display_text()`.
    pub fn cursor_char_pos(&self) -> usize {
        self.kana_prefix.chars().count()
            + roman_to_kana(&self.roman_tail, false).chars().count()
    }

    pub fn is_empty(&self) -> bool {
        self.kana_prefix.is_empty() && self.roman_tail.is_empty() && self.after_cursor.is_empty()
    }

    pub fn kana_prefix(&self) -> &str {
        &self.kana_prefix
    }

    /// Returns all committed + display-resolved kana (including `"nn"` -> `"ん"`, and optionally
    /// trailing single `"n"` -> `"ん"` when `finish_trailing_n` is true) without mutating `roman_tail`.
    pub fn kana_for_lookup(&self, finish_trailing_n: bool) -> String {
        let mut s = self.kana_prefix.clone();
        if !self.roman_tail.is_empty() {
            let tail = roman_to_kana(&self.roman_tail, finish_trailing_n);
            let split_byte = tail
                .char_indices()
                .find(|&(_, c)| c.is_ascii())
                .map(|(i, _)| i)
                .unwrap_or(tail.len());
            s.push_str(&tail[..split_byte]);
        }
        if !self.after_cursor.is_empty() {
            s.push_str(&self.after_cursor);
        }
        s
    }

    /// Returns any unconverted trailing ASCII letters (e.g. `"k"` in `kyouhak`) so live conversion
    /// preedit never hides unfinished romaji keystrokes, without duplicating interior ASCII+kana (`tyぽ`).
    pub fn pending_ascii_tail(&self, finish_trailing_n: bool) -> String {
        if !self.after_cursor.is_empty() || self.roman_tail.is_empty() {
            return String::new();
        }
        let tail = roman_to_kana(&self.roman_tail, finish_trailing_n);
        let trailing_start = tail
            .char_indices()
            .rev()
            .take_while(|&(_, c)| c.is_ascii())
            .last()
            .map(|(i, _)| i)
            .unwrap_or(tail.len());
        tail[trailing_start..].to_string()
    }

    /// Returns true if the preedit contains unconverted ASCII letters before a kana character
    /// (e.g. `typo` -> `tyぽ`, `cpu` -> `cぷ`, `github` -> `ぎtふb`), indicating an English/ASCII word.
    pub fn has_interior_ascii(&self) -> bool {
        let disp = self.display_text();
        let mut saw_ascii_alpha = false;
        for ch in disp.chars() {
            if ch.is_ascii_alphabetic() {
                saw_ascii_alpha = true;
            } else if saw_ascii_alpha && !ch.is_ascii() {
                return true;
            }
        }
        false
    }

    pub fn display_text(&self) -> String {
        let mut s = self.kana_prefix.clone();
        s.push_str(&roman_to_kana(&self.roman_tail, false));
        s.push_str(&self.after_cursor);
        s
    }

    pub fn finish(&mut self) -> String {
        if !self.roman_tail.is_empty() {
            let tail = roman_to_kana(&self.roman_tail, true);
            self.kana_prefix.push_str(&tail);
            self.roman_tail.clear();
        }
        if !self.after_cursor.is_empty() {
            self.kana_prefix.push_str(&self.after_cursor);
            self.after_cursor.clear();
        }
        self.kana_prefix.clone()
    }
}

/// Pure flicker-free live-conversion preview composer (macOS Live Conversion style).
///
/// Retains the previously converted prefix (`converted_surface`) while the user keeps typing
/// beyond `converted_reading`, appending only the unconverted kana suffix and pending romaji tail.
/// Returns `None` as soon as the user backspaces before `converted_reading`.
pub fn compose_sticky_live_preview(
    converted_reading: &str,
    converted_surface: &str,
    current_kana: &str,
    pred_reading: &str,
    pending_ascii_tail: &str,
) -> Option<String> {
    if converted_reading.is_empty() || converted_surface.is_empty() {
        return None;
    }
    let suffix = current_kana
        .strip_prefix(converted_reading)
        .or_else(|| pred_reading.strip_prefix(converted_reading))?;
    let mut out =
        String::with_capacity(converted_surface.len() + suffix.len() + pending_ascii_tail.len());
    out.push_str(converted_surface);
    out.push_str(suffix);
    out.push_str(pending_ascii_tail);
    Some(out)
}

/// Returns `true` when raw ASCII typed from Japanese mode unambiguously indicates a URL,
/// filesystem/home path, slash command, or `@` mention and should auto-switch to temporary ASCII.
pub fn is_auto_ascii_trigger(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    if [
        "http:", "https:", "www.", "ftp:", "file:", "mailto:", "ssh:",
    ]
    .iter()
    .any(|p| lower.starts_with(p))
    {
        return true;
    }
    if raw.starts_with("./") || raw.starts_with("../") || raw.starts_with("~/") {
        return true;
    }
    if raw.starts_with('/')
        && raw
            .as_bytes()
            .get(1)
            .is_some_and(u8::is_ascii_alphabetic)
    {
        return true;
    }
    if raw.starts_with('@')
        && raw
            .as_bytes()
            .get(1)
            .is_some_and(u8::is_ascii_alphabetic)
    {
        return true;
    }
    false
}

/// Returns `true` if `s` contains URL/path/mention delimiters where English/JP word completion
/// should be suppressed.
pub fn is_url_or_path_token(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c, '/' | ':' | '@' | '.' | '\\'))
}

/// Applies the casing pattern of `typed_prefix` (`"HT"` -> ALL CAPS, `"Typ"` -> Title/CamelCase)
/// onto `suggestion`, preserving any interior CamelCase already present in `suggestion`.
pub fn apply_word_case(typed_prefix: &str, suggestion: &str) -> String {
    if typed_prefix.is_empty() || suggestion.is_empty() {
        return suggestion.to_string();
    }
    let has_alpha = typed_prefix.bytes().any(|b| b.is_ascii_alphabetic());
    let all_upper = has_alpha
        && typed_prefix.len() >= 2
        && typed_prefix
            .bytes()
            .all(|b| !b.is_ascii_alphabetic() || b.is_ascii_uppercase());
    if all_upper {
        return suggestion.to_ascii_uppercase();
    }
    if typed_prefix
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_uppercase())
    {
        let has_interior_upper = suggestion.chars().skip(1).any(|c| c.is_ascii_uppercase());
        let mut chars = suggestion.chars();
        if let Some(first) = chars.next() {
            let mut out = String::with_capacity(suggestion.len());
            out.push(first.to_ascii_uppercase());
            if has_interior_upper {
                out.push_str(chars.as_str());
            } else {
                for c in chars {
                    out.push(c.to_ascii_lowercase());
                }
            }
            return out;
        }
    }
    suggestion.to_string()
}

/// OS-agnostic modifier flags normalized from IBus / Win32 TSF / macOS IMK.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImeModifiers {
    #[serde(default)]
    pub shift: bool,
    #[serde(default)]
    pub ctrl: bool,
    #[serde(default)]
    pub alt: bool,
    #[serde(default)]
    pub super_or_meta: bool,
    #[serde(default)]
    pub is_release: bool,
}

/// OS-agnostic logical key normalized from IBus keysyms, Win32 VK codes, or macOS key events.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum ImeKey {
    Char(char),
    /// Top-row digit `'1'..='8'` eligible for candidate selection in `Converting` mode.
    DigitSelect(usize, char),
    Space,
    Enter,
    Backspace,
    Delete,
    Escape,
    Tab,
    BackTab,
    Left,
    Right,
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
    FnKana(KanaTransform),
    ToggleDirectMode,
    SwitchDirectMode,
    SwitchKanaMode,
    Convert,
    Other,
}

/// Current input session mode passed into `InputKeyFsm::decide` and synced from core to OS frontends.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum InputModeKind {
    #[default]
    Idle,
    ZeroQuery { expanded: bool },
    Composing {
        has_predictions: bool,
        #[serde(default)]
        temp_ascii: bool,
    },
    Converting,
}

/// Authoritative input state snapshot emitted by the shared IME core in every action
/// so Linux (IBus), Windows (TSF), and macOS (IMK) frontends never guess or drift from server state.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputStateSync {
    pub mode: InputModeKind,
    pub direct_mode: bool,
}

/// Pure semantic command produced by `InputKeyFsm::decide`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputCommand {
    /// Do not consume key; pass through to host application (optionally clearing stale Idle context).
    PassThrough { clear_idle_context: bool },
    /// Toggle Direct ASCII <-> Kana input mode.
    ToggleDirectMode,
    /// Explicitly set Direct ASCII (`true`) or Kana (`false`) mode.
    SetDirectMode(bool),
    /// Trigger one-key post-commit retroactive context fix (`Alt+Z` or `Ctrl+Shift+R`) if pending.
    ApplyRetroFix,
    /// `Idle` / `ZeroQuery`: commit the requested space and dismiss predictions.
    CommitLiteral(&'static str),
    /// `Idle`: reconvert currently selected text in host application (`Henkan` / `Convert`).
    IdleReconvert,
    /// `ZeroQuery`: immediately commit the top (or selected) post-commit follow-up prediction (`Tab`, or `Enter` when expanded).
    ZeroQueryAccept,
    /// `ZeroQuery`: expand the 1-line chip / move selection cursor (`Down` / `Up`).
    ZeroQueryStep(isize),
    /// `ZeroQuery`: dismiss the zero-query UI, optionally passing the key through and/or clearing Idle context.
    ZeroQueryDismiss {
        pass_through: bool,
        clear_idle_context: bool,
    },
    /// `Idle -> Composing`: start a new composition with `ch`.
    StartComposing(char),
    /// `Composing`: cancel prediction selection or cancel entire composition (`Idle`).
    ComposingEscape,
    /// `Composing`: clear prediction selection or backspace preedit (returning to `Idle` if empty).
    ComposingBackspace,
    /// `Composing`: forward-delete character after inline cursor (`Delete`).
    ComposingDelete,
    /// `Composing`: move inline cursor left (`-1`) or right (`+1`).
    ComposingMoveCursor(isize),
    /// `Composing`: move inline cursor to start of preedit (`Home`).
    ComposingHome,
    /// `Composing`: move inline cursor to end of preedit (`End`).
    ComposingEnd,
    /// `Composing -> Idle`: commit selected prediction / live conversion / raw reading.
    ComposingEnter,
    /// `Composing`: accept top/selected inline prediction immediately on `Tab` (falls back to cycle if inline mode is off).
    ComposingTabAccept,
    /// `Composing`: cycle inline predictions (`Shift+Tab` / `BackTab` / legacy `Tab`).
    ComposingCyclePred { reverse: bool },
    /// `Composing`: step prediction cursor up (`Up`).
    ComposingStepPredUp,
    /// `Composing`: step prediction cursor down (`Down` when predictions exist).
    ComposingStepPredDown,
    /// `Composing`: apply kana/ASCII width transform (`F6..=F10` or `Ctrl+U/I/O/P/T`).
    ComposingTransform(KanaTransform),
    /// `Composing`: insert literal ASCII space while in temporary ASCII mode (`Space`).
    ComposingInsertSpace,
    /// `Composing -> Converting`: open conversion candidate menu (`Space` / `Henkan`).
    ComposingStartConvert,
    /// `Composing`: append printable ASCII char (committing selected prediction first if any).
    ComposingAppendChar(char),
    /// `Composing`: swallow navigation keys (`PgUp/PgDn`) without passing through.
    ComposingKeep,
    /// `Converting -> Composing`: revert conversion back to editable kana preedit.
    ConvertingCancelToComposing,
    /// `Converting`: move candidate selection cursor by `delta`.
    ConvertingCursorStep(isize),
    /// `Converting`: move candidate menu page by `page_delta`.
    ConvertingPageStep(isize),
    /// `Converting`: switch candidate category tab by `delta` (`Tab` / `Shift+Tab`), falling back to cursor step when no extra tabs exist or lookup is hidden.
    ConvertingTabStep(isize),
    /// `Converting`: focus adjacent bunsetsu segment (`Left` / `Right`), or switch category tabs on single-segment lookup.
    ConvertingSegmentFocus(isize),
    /// `Converting`: resize focused bunsetsu boundary (`Shift+Left` / `Shift+Right`).
    ConvertingSegmentResize(isize),
    /// `Converting`: select and commit 0-based candidate index on current page (`1`..`8`).
    ConvertingSelectNumber(usize),
    /// `Converting`: delete currently selected learned candidate from history (`Shift+Delete` / `Ctrl+Delete`).
    ConvertingDeleteHistory,
    /// `Converting`: transform reading or focused segment (`F6..=F10` or `Ctrl+U/I/O/P/T`).
    ConvertingTransform(KanaTransform),
    /// `Converting -> Idle`: commit selected candidate.
    ConvertingCommit,
    /// `Converting -> Converting|Idle`: commit focused prefix segments `0..=focused` and continue converting the tail (`Shift+Enter` / `Ctrl+Enter` / `Ctrl+Down`).
    ConvertingPartialCommit,
    /// `Converting -> Composing`: commit selected candidate and immediately start new composition with `ch`.
    ConvertingCommitAndStart(char),
    /// `Converting`: absorb unrecognized keys without closing candidate window.
    ConvertingKeep,
}

/// Stateless, pure, OS-agnostic Japanese IME key-transition Finite State Machine.
pub struct InputKeyFsm;

impl InputKeyFsm {
    /// Deterministically maps `(mode, key, mods, direct_mode, purpose_sensitive, toggle_ascii_key)`
    /// to a single semantic `InputCommand`.
    pub fn decide(
        mode: InputModeKind,
        key: ImeKey,
        mods: ImeModifiers,
        direct_mode: bool,
        purpose_sensitive: bool,
        toggle_ascii_key: bool,
    ) -> InputCommand {
        if mods.is_release || mods.super_or_meta || purpose_sensitive {
            return InputCommand::PassThrough {
                clear_idle_context: false,
            };
        }

        // 1. Mode switching (Zenkaku/Hankaku, Eisu, Alt+`, Muhenkan, Henkan/Hiragana_Katakana)
        if toggle_ascii_key {
            let is_toggle = (!mods.ctrl && key == ImeKey::ToggleDirectMode)
                || (mods.alt && !mods.ctrl && key == ImeKey::Char('`'));
            if is_toggle {
                return InputCommand::ToggleDirectMode;
            }
            if !mods.ctrl
                && !mods.alt
                && key == ImeKey::SwitchDirectMode
                && matches!(mode, InputModeKind::Idle | InputModeKind::ZeroQuery { .. })
            {
                return InputCommand::SetDirectMode(true);
            }
            if !mods.ctrl
                && !mods.alt
                && matches!(key, ImeKey::Convert | ImeKey::SwitchKanaMode)
                && direct_mode
            {
                return InputCommand::SetDirectMode(false);
            }
        }

        // 2. Alt shortcuts (only Alt+Z retroactive fix while Idle/ZeroQuery; everything else passes through)
        if mods.alt {
            if !mods.ctrl
                && matches!(key, ImeKey::Char('z' | 'Z'))
                && matches!(mode, InputModeKind::Idle | InputModeKind::ZeroQuery { .. })
            {
                return InputCommand::ApplyRetroFix;
            }
            if matches!(mode, InputModeKind::ZeroQuery { .. }) {
                return InputCommand::ZeroQueryDismiss {
                    pass_through: true,
                    clear_idle_context: false,
                };
            }
            return InputCommand::PassThrough {
                clear_idle_context: false,
            };
        }

        // 3. Direct ASCII mode passes all remaining keys straight through
        if direct_mode {
            return InputCommand::PassThrough {
                clear_idle_context: false,
            };
        }

        // 4. Ctrl shortcuts (Idle/ZeroQuery: only Ctrl+Shift+R retro fix; Active: classic Japanese IME Ctrl keys)
        let effective_key = if mods.ctrl {
            if matches!(mode, InputModeKind::Idle | InputModeKind::ZeroQuery { .. }) {
                if mods.shift && matches!(key, ImeKey::Char('r' | 'R')) {
                    return InputCommand::ApplyRetroFix;
                }
                if matches!(mode, InputModeKind::ZeroQuery { .. }) {
                    return InputCommand::ZeroQueryDismiss {
                        pass_through: true,
                        clear_idle_context: false,
                    };
                }
                return InputCommand::PassThrough {
                    clear_idle_context: false,
                };
            }
            match key {
                ImeKey::Enter if matches!(mode, InputModeKind::Converting) => {
                    return InputCommand::ConvertingPartialCommit;
                }
                ImeKey::Down if matches!(mode, InputModeKind::Converting) => {
                    return InputCommand::ConvertingPartialCommit;
                }
                ImeKey::Char('h' | 'H') => ImeKey::Backspace,
                ImeKey::Char('m' | 'M' | 'j' | 'J') => ImeKey::Enter,
                ImeKey::Char('g' | 'G') => ImeKey::Escape,
                ImeKey::Char('u' | 'U') => ImeKey::FnKana(KanaTransform::Hiragana),
                ImeKey::Char('i' | 'I') => ImeKey::FnKana(KanaTransform::Katakana),
                ImeKey::Char('o' | 'O') => ImeKey::FnKana(KanaTransform::HalfwidthKatakana),
                ImeKey::Char('p' | 'P') => ImeKey::FnKana(KanaTransform::FullwidthAscii),
                ImeKey::Char('t' | 'T') => ImeKey::FnKana(KanaTransform::HalfwidthAscii),
                ImeKey::Delete => ImeKey::Delete,
                _ => {
                    return InputCommand::PassThrough {
                        clear_idle_context: false,
                    };
                }
            }
        } else {
            key
        };

        // 5. State-specific transitions
        match mode {
            InputModeKind::Idle | InputModeKind::ZeroQuery { .. } if effective_key == ImeKey::Space => {
                InputCommand::CommitLiteral(if mods.shift { " " } else { "　" })
            }
            InputModeKind::Idle => match effective_key {
                ImeKey::Convert => InputCommand::IdleReconvert,
                ImeKey::Char(ch) | ImeKey::DigitSelect(_, ch) if ch.is_ascii_graphic() => {
                    InputCommand::StartComposing(ch)
                }
                ImeKey::Enter
                | ImeKey::Backspace
                | ImeKey::Delete
                | ImeKey::Escape
                | ImeKey::Left
                | ImeKey::Right
                | ImeKey::Up
                | ImeKey::Down
                | ImeKey::Home
                | ImeKey::End => InputCommand::PassThrough {
                    clear_idle_context: true,
                },
                _ => InputCommand::PassThrough {
                    clear_idle_context: false,
                },
            },
            InputModeKind::ZeroQuery { expanded } => match effective_key {
                ImeKey::Tab if !mods.shift => InputCommand::ZeroQueryAccept,
                ImeKey::Down => InputCommand::ZeroQueryStep(1),
                ImeKey::Up if expanded => InputCommand::ZeroQueryStep(-1),
                ImeKey::Enter if expanded => InputCommand::ZeroQueryAccept,
                ImeKey::Escape => InputCommand::ZeroQueryDismiss {
                    pass_through: false,
                    clear_idle_context: false,
                },
                ImeKey::Convert => InputCommand::IdleReconvert,
                ImeKey::Char(ch) | ImeKey::DigitSelect(_, ch) if ch.is_ascii_graphic() => {
                    InputCommand::StartComposing(ch)
                }
                ImeKey::Enter
                | ImeKey::Backspace
                | ImeKey::Delete
                | ImeKey::Left
                | ImeKey::Right
                | ImeKey::Up
                | ImeKey::Home
                | ImeKey::End => InputCommand::ZeroQueryDismiss {
                    pass_through: true,
                    clear_idle_context: true,
                },
                _ => InputCommand::ZeroQueryDismiss {
                    pass_through: true,
                    clear_idle_context: false,
                },
            },
            InputModeKind::Composing {
                has_predictions,
                temp_ascii,
            } => match effective_key {
                ImeKey::Escape => InputCommand::ComposingEscape,
                ImeKey::Backspace => InputCommand::ComposingBackspace,
                ImeKey::Delete => InputCommand::ComposingDelete,
                ImeKey::Enter => InputCommand::ComposingEnter,
                ImeKey::Tab if has_predictions && !mods.shift => {
                    InputCommand::ComposingTabAccept
                }
                ImeKey::Tab => InputCommand::ComposingCyclePred {
                    reverse: mods.shift,
                },
                ImeKey::BackTab => InputCommand::ComposingCyclePred { reverse: true },
                ImeKey::FnKana(tf) => InputCommand::ComposingTransform(tf),
                ImeKey::Up => InputCommand::ComposingStepPredUp,
                ImeKey::Down if has_predictions => InputCommand::ComposingStepPredDown,
                ImeKey::Space if temp_ascii => InputCommand::ComposingInsertSpace,
                ImeKey::Space | ImeKey::Convert | ImeKey::Down => {
                    InputCommand::ComposingStartConvert
                }
                ImeKey::Char(ch) | ImeKey::DigitSelect(_, ch) if ch.is_ascii_graphic() => {
                    InputCommand::ComposingAppendChar(ch)
                }
                ImeKey::Left => InputCommand::ComposingMoveCursor(-1),
                ImeKey::Right => InputCommand::ComposingMoveCursor(1),
                ImeKey::Home => InputCommand::ComposingHome,
                ImeKey::End => InputCommand::ComposingEnd,
                ImeKey::PageUp | ImeKey::PageDown => InputCommand::ComposingKeep,
                _ => InputCommand::PassThrough {
                    clear_idle_context: false,
                },
            },
            InputModeKind::Converting => match effective_key {
                ImeKey::Escape | ImeKey::Backspace => InputCommand::ConvertingCancelToComposing,
                ImeKey::Delete if mods.ctrl || mods.shift => InputCommand::ConvertingDeleteHistory,
                ImeKey::Space | ImeKey::Down => InputCommand::ConvertingCursorStep(1),
                ImeKey::Tab => InputCommand::ConvertingTabStep(if mods.shift { -1 } else { 1 }),
                ImeKey::BackTab => InputCommand::ConvertingTabStep(-1),
                ImeKey::Up => InputCommand::ConvertingCursorStep(-1),
                ImeKey::FnKana(tf) => InputCommand::ConvertingTransform(tf),
                ImeKey::PageDown => InputCommand::ConvertingPageStep(1),
                ImeKey::PageUp => InputCommand::ConvertingPageStep(-1),
                ImeKey::Left => {
                    if mods.shift {
                        InputCommand::ConvertingSegmentResize(-1)
                    } else {
                        InputCommand::ConvertingSegmentFocus(-1)
                    }
                }
                ImeKey::Right => {
                    if mods.shift {
                        InputCommand::ConvertingSegmentResize(1)
                    } else {
                        InputCommand::ConvertingSegmentFocus(1)
                    }
                }
                ImeKey::DigitSelect(idx, _) => InputCommand::ConvertingSelectNumber(idx),
                ImeKey::Enter if mods.shift => InputCommand::ConvertingPartialCommit,
                ImeKey::Enter => InputCommand::ConvertingCommit,
                ImeKey::Char(ch) if ch.is_ascii_graphic() => {
                    InputCommand::ConvertingCommitAndStart(ch)
                }
                _ => InputCommand::ConvertingKeep,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preedit_buffer_tracks_raw_ascii_provenance_across_backspace() {
        let mut buf = PreeditBuffer::default();
        for c in "koreha".chars() {
            buf.push_char(c);
        }
        assert_eq!(buf.display_text(), "これは");
        assert_eq!(buf.raw_ascii(), "koreha");

        assert!(buf.backspace());
        assert_eq!(buf.display_text(), "これ");
        assert_eq!(buf.raw_ascii(), "kore");

        buf.push_char('h');
        buf.push_char('a');
        assert_eq!(buf.display_text(), "これは");
        assert_eq!(buf.raw_ascii(), "koreha");

        // Deleting all the way to empty restores clean provenance for the next word
        while buf.backspace() {}
        assert!(buf.is_empty());
        for c in "typo".chars() {
            buf.push_char(c);
        }
        assert_eq!(buf.raw_ascii(), "typo");
        assert!(buf.has_interior_ascii());
    }

    #[test]
    fn input_key_fsm_transitions_are_complete_and_deterministic() {
        let none = ImeModifiers::default();
        let ctrl = ImeModifiers {
            ctrl: true,
            ..none
        };
        let shift = ImeModifiers {
            shift: true,
            ..none
        };
        let alt = ImeModifiers { alt: true, ..none };

        // Idle -> Composing
        assert_eq!(
            InputKeyFsm::decide(InputModeKind::Idle, ImeKey::Char('k'), none, false, false, true),
            InputCommand::StartComposing('k')
        );
        // Idle Enter clears stale context
        assert_eq!(
            InputKeyFsm::decide(InputModeKind::Idle, ImeKey::Enter, none, false, false, true),
            InputCommand::PassThrough {
                clear_idle_context: true
            }
        );
        // Alt+Z / Ctrl+Shift+R retroactive fix only while Idle
        assert_eq!(
            InputKeyFsm::decide(InputModeKind::Idle, ImeKey::Char('z'), alt, false, false, true),
            InputCommand::ApplyRetroFix
        );
        assert_eq!(
            InputKeyFsm::decide(
                InputModeKind::Idle,
                ImeKey::Char('R'),
                ImeModifiers {
                    ctrl: true,
                    shift: true,
                    ..none
                },
                false,
                false,
                true
            ),
            InputCommand::ApplyRetroFix
        );
        // Bare F7 passes through while Idle, and transforms to Katakana while Composing/Converting;
        // Ctrl+I also transforms to Katakana while Composing.
        assert_eq!(
            InputKeyFsm::decide(
                InputModeKind::Idle,
                ImeKey::FnKana(KanaTransform::Katakana),
                none,
                false,
                false,
                true
            ),
            InputCommand::PassThrough {
                clear_idle_context: false
            }
        );
        assert_eq!(
            InputKeyFsm::decide(
                InputModeKind::Composing {
                    has_predictions: false,
                    temp_ascii: false,
                },
                ImeKey::FnKana(KanaTransform::Katakana),
                none,
                false,
                false,
                true
            ),
            InputCommand::ComposingTransform(KanaTransform::Katakana)
        );
        assert_eq!(
            InputKeyFsm::decide(
                InputModeKind::Converting,
                ImeKey::FnKana(KanaTransform::Katakana),
                none,
                false,
                false,
                true
            ),
            InputCommand::ConvertingTransform(KanaTransform::Katakana)
        );
        for mode in [
            InputModeKind::Idle,
            InputModeKind::ZeroQuery { expanded: false },
            InputModeKind::ZeroQuery { expanded: true },
        ] {
            for (mods, expected) in [(none, "　"), (shift, " ")] {
                assert_eq!(
                    InputKeyFsm::decide(mode, ImeKey::Space, mods, false, false, true),
                    InputCommand::CommitLiteral(expected),
                    "Japanese space width must depend only on Shift: {mode:?}, {mods:?}"
                );
                assert_eq!(
                    InputKeyFsm::decide(mode, ImeKey::Space, mods, true, false, true),
                    InputCommand::PassThrough { clear_idle_context: false },
                    "Direct input must leave Space to the host: {mode:?}, {mods:?}"
                );
            }
        }
        // Henkan reconverts in Idle; Ctrl+Delete deletes history
        assert_eq!(
            InputKeyFsm::decide(InputModeKind::Idle, ImeKey::Convert, none, false, false, true),
            InputCommand::IdleReconvert
        );
        assert_eq!(
            InputKeyFsm::decide(InputModeKind::Converting, ImeKey::Delete, ctrl, false, false, true),
            InputCommand::ConvertingDeleteHistory
        );
        assert_eq!(
            InputKeyFsm::decide(InputModeKind::Converting, ImeKey::Delete, shift, false, false, true),
            InputCommand::ConvertingDeleteHistory
        );
        assert_eq!(
            InputKeyFsm::decide(InputModeKind::Composing { has_predictions: false, temp_ascii: false }, ImeKey::Left, none, false, false, true),
            InputCommand::ComposingMoveCursor(-1)
        );
        assert_eq!(
            InputKeyFsm::decide(InputModeKind::Composing { has_predictions: false, temp_ascii: false }, ImeKey::Delete, none, false, false, true),
            InputCommand::ComposingDelete
        );
        assert_eq!(
            InputKeyFsm::decide(
                InputModeKind::Composing {
                    has_predictions: false,
                    temp_ascii: false,
                },
                ImeKey::Char('i'),
                ctrl,
                false,
                false,
                true
            ),
            InputCommand::ComposingTransform(KanaTransform::Katakana)
        );
        // Converting: Shift+Right resizes segment; Right focuses next segment; DigitSelect picks candidate
        assert_eq!(
            InputKeyFsm::decide(InputModeKind::Converting, ImeKey::Right, shift, false, false, true),
            InputCommand::ConvertingSegmentResize(1)
        );
        assert_eq!(
            InputKeyFsm::decide(InputModeKind::Converting, ImeKey::Right, none, false, false, true),
            InputCommand::ConvertingSegmentFocus(1)
        );
        assert_eq!(
            InputKeyFsm::decide(
                InputModeKind::Converting,
                ImeKey::DigitSelect(2, '3'),
                none,
                false,
                false,
                true
            ),
            InputCommand::ConvertingSelectNumber(2)
        );
        // ZeroQuery transitions
        assert_eq!(
            InputKeyFsm::decide(
                InputModeKind::ZeroQuery { expanded: false },
                ImeKey::Tab,
                none,
                false,
                false,
                true
            ),
            InputCommand::ZeroQueryAccept
        );
        assert_eq!(
            InputKeyFsm::decide(
                InputModeKind::ZeroQuery { expanded: false },
                ImeKey::Tab,
                shift,
                false,
                false,
                true
            ),
            InputCommand::ZeroQueryDismiss {
                pass_through: true,
                clear_idle_context: false
            }
        );
        assert_eq!(
            InputKeyFsm::decide(
                InputModeKind::ZeroQuery { expanded: false },
                ImeKey::Down,
                none,
                false,
                false,
                true
            ),
            InputCommand::ZeroQueryStep(1)
        );
        assert_eq!(
            InputKeyFsm::decide(
                InputModeKind::ZeroQuery { expanded: true },
                ImeKey::Up,
                none,
                false,
                false,
                true
            ),
            InputCommand::ZeroQueryStep(-1)
        );
        assert_eq!(
            InputKeyFsm::decide(
                InputModeKind::ZeroQuery { expanded: true },
                ImeKey::Enter,
                none,
                false,
                false,
                true
            ),
            InputCommand::ZeroQueryAccept
        );
        assert_eq!(
            InputKeyFsm::decide(
                InputModeKind::ZeroQuery { expanded: false },
                ImeKey::Enter,
                none,
                false,
                false,
                true
            ),
            InputCommand::ZeroQueryDismiss {
                pass_through: true,
                clear_idle_context: true
            }
        );
        assert_eq!(
            InputKeyFsm::decide(
                InputModeKind::ZeroQuery { expanded: false },
                ImeKey::Escape,
                none,
                false,
                false,
                true
            ),
            InputCommand::ZeroQueryDismiss {
                pass_through: false,
                clear_idle_context: false
            }
        );
        assert_eq!(
            InputKeyFsm::decide(
                InputModeKind::ZeroQuery { expanded: false },
                ImeKey::Backspace,
                none,
                false,
                false,
                true
            ),
            InputCommand::ZeroQueryDismiss {
                pass_through: true,
                clear_idle_context: true
            }
        );
        assert_eq!(
            InputKeyFsm::decide(
                InputModeKind::ZeroQuery { expanded: false },
                ImeKey::Char('z'),
                alt,
                false,
                false,
                true
            ),
            InputCommand::ApplyRetroFix
        );
        assert_eq!(
            InputKeyFsm::decide(
                InputModeKind::ZeroQuery { expanded: false },
                ImeKey::Char('a'),
                none,
                false,
                false,
                true
            ),
            InputCommand::StartComposing('a')
        );
        // Composing Tab accept when predictions exist
        assert_eq!(
            InputKeyFsm::decide(
                InputModeKind::Composing {
                    has_predictions: true,
                    temp_ascii: false,
                },
                ImeKey::Tab,
                none,
                false,
                false,
                true
            ),
            InputCommand::ComposingTabAccept
        );
        assert_eq!(
            InputKeyFsm::decide(
                InputModeKind::Composing {
                    has_predictions: true,
                    temp_ascii: false,
                },
                ImeKey::Tab,
                shift,
                false,
                false,
                true
            ),
            InputCommand::ComposingCyclePred { reverse: true }
        );
        // Temp-ASCII composing: Space inserts literal space, Convert still converts, Tab accepts
        assert_eq!(
            InputKeyFsm::decide(
                InputModeKind::Composing {
                    has_predictions: true,
                    temp_ascii: true,
                },
                ImeKey::Space,
                none,
                false,
                false,
                true
            ),
            InputCommand::ComposingInsertSpace
        );
        assert_eq!(
            InputKeyFsm::decide(
                InputModeKind::Composing {
                    has_predictions: false,
                    temp_ascii: true,
                },
                ImeKey::Convert,
                none,
                false,
                false,
                true
            ),
            InputCommand::ComposingStartConvert
        );
    }

    #[test]
    fn temp_ascii_buffer_triggers_and_case_helpers() {
        for trigger in [
            "http:",
            "HTTPS:",
            "www.",
            "ftp:",
            "file:",
            "mailto:",
            "ssh:",
            "./",
            "../",
            "~/",
            "/grill",
            "@yu",
        ] {
            assert!(is_auto_ascii_trigger(trigger), "expected trigger: {trigger}");
        }
        for non_trigger in ["/", ".", "~", "@", "kaeru", "http", "www", "./ "[..1].as_ref()] {
            assert!(
                !is_auto_ascii_trigger(non_trigger),
                "unexpected trigger: {non_trigger}"
            );
        }
        assert!(is_url_or_path_token("https://example.com"));
        assert!(is_url_or_path_token("./kaeru.sh"));
        assert!(!is_url_or_path_token("TypeScript"));

        assert_eq!(apply_word_case("HT", "http"), "HTTP");
        assert_eq!(apply_word_case("Typ", "TypeScript"), "TypeScript");
        assert_eq!(apply_word_case("Rus", "rust"), "Rust");
        assert_eq!(apply_word_case("rus", "rust"), "rust");

        let mut buf = PreeditBuffer::from_raw_ascii("GitHub ".into());
        buf.push_raw_ascii('T');
        buf.push_raw_ascii('y');
        buf.push_raw_ascii('p');
        assert_eq!(buf.display_text(), "GitHub Typ");
        assert_eq!(buf.current_ascii_word_before_cursor(), "Typ");
        assert_eq!(buf.ascii_prefix_before_current_word(), "GitHub ");
        buf.replace_current_word_before_cursor("TypeScript");
        assert_eq!(buf.finish(), "GitHub TypeScript");
    }

    #[test]
    fn kana_transforms_cover_all_five_modes() {
        assert_eq!(
            apply_kana_transform(KanaTransform::Hiragana, "きょう", "kyou"),
            "きょう"
        );
        assert_eq!(
            apply_kana_transform(KanaTransform::Katakana, "きょう", "kyou"),
            "キョウ"
        );
        assert_eq!(
            apply_kana_transform(KanaTransform::HalfwidthKatakana, "がっこう", "gakkou"),
            "ｶﾞｯｺｳ"
        );
        assert_eq!(
            apply_kana_transform(KanaTransform::FullwidthAscii, "てすと", "test"),
            "ｔｅｓｔ"
        );
        assert_eq!(
            apply_kana_transform(KanaTransform::HalfwidthAscii, "てすと", "test"),
            "test"
        );
    }

    #[test]
    fn ime_key_and_modifiers_serde_roundtrip() {
        let keys = [
            ImeKey::Char('k'),
            ImeKey::DigitSelect(2, '3'),
            ImeKey::Space,
            ImeKey::Enter,
            ImeKey::FnKana(KanaTransform::Katakana),
            ImeKey::ToggleDirectMode,
            ImeKey::Other,
        ];
        for key in keys {
            let json = serde_json::to_string(&key).expect("serialize ImeKey");
            let back: ImeKey = serde_json::from_str(&json).expect("deserialize ImeKey");
            assert_eq!(back, key);
        }
        let mods = ImeModifiers {
            shift: true,
            ctrl: false,
            alt: true,
            super_or_meta: false,
            is_release: false,
        };
        let json = serde_json::to_string(&mods).expect("serialize ImeModifiers");
        let back: ImeModifiers = serde_json::from_str(&json).expect("deserialize ImeModifiers");
        assert_eq!(back, mods);
        // Omitted fields default to false
        let minimal: ImeModifiers = serde_json::from_str("{}").expect("empty mods");
        assert_eq!(minimal, ImeModifiers::default());
    }

    #[test]
    fn preedit_buffer_standard_japanese_ime_nn_rules() {
        for (romaji, expected) in [
            ("sennyou", "せんよう"),
            ("sennnyou", "せんにょう"),
            ("rennai", "れんあい"),
            ("gennin", "げんいん"),
            ("honnyaku", "ほんやく"),
            ("shinnyou", "しんよう"),
            ("kanni", "かんい"),
            ("konnnichiha", "こんにちは"),
            ("kon'nichiha", "こんにちは"),
            ("annnai", "あんない"),
            ("xn", "ん"),
        ] {
            let mut buf = PreeditBuffer::default();
            for ch in romaji.chars() {
                assert!(buf.push_char(ch));
            }
            assert_eq!(buf.finish(), expected, "failed for {romaji}");
        }
    }

    #[test]
    fn preedit_edits_keep_complete_spellings_and_respect_unknown_origins() {
        for (keys, expected, raw) in [
            ("shika", "し", "shi"),
            ("sika", "し", "si"),
            ("tann", "た", "ta"),
            ("typo", "ty", "ty"),
            ("kyou", "きょ", "kyo"),
            ("kya", "き", "ki"),
            ("tesuk", "てす", "tesu"),
        ] {
            let mut buf = PreeditBuffer::default();
            for ch in keys.chars() {
                buf.push_char(ch);
            }
            assert!(buf.backspace());
            assert_eq!(buf.display_text(), expected, "after Backspace on {keys}");
            assert_eq!(buf.raw_ascii(), raw, "after Backspace on {keys}");
        }

        let mut buf = PreeditBuffer::default();
        for ch in "shikya".chars() {
            buf.push_char(ch);
        }
        assert!(buf.move_cursor(-1));
        assert_eq!(buf.raw_ascii(), "shikya");
        buf.push_char('a');
        assert_eq!(buf.display_text(), "しきあゃ");
        assert_eq!(buf.raw_ascii(), "shikiaxya");
        assert!(buf.delete());
        assert_eq!(buf.raw_ascii(), "shikia");

        let mut buf = PreeditBuffer::from_kana("これ".into());
        for ch in "ha".chars() {
            buf.push_char(ch);
        }
        assert_eq!(buf.finish(), "これは");
        assert_eq!(
            buf.raw_ascii(),
            "",
            "a restored reading must never supply only the suffix ha"
        );
    }

    #[test]
    fn preedit_buffer_inline_cursor_edit_and_delete() {
        let mut buf = PreeditBuffer::default();
        for ch in "kasa".chars() {
            assert!(buf.push_char(ch));
        }
        assert_eq!(buf.display_text(), "かさ");
        assert_eq!(buf.cursor_char_pos(), 2);

        assert!(buf.move_cursor(-1));
        assert_eq!(buf.cursor_char_pos(), 1);
        for ch in "na".chars() {
            assert!(buf.push_char(ch));
        }
        assert_eq!(buf.display_text(), "かなさ");
        assert_eq!(buf.raw_ascii(), "kanasa");
        assert_eq!(buf.cursor_char_pos(), 2);

        assert!(buf.delete());
        assert_eq!(buf.display_text(), "かな");
        assert!(buf.move_home());
        assert_eq!(buf.cursor_char_pos(), 0);
        assert!(buf.move_end());
        assert_eq!(buf.cursor_char_pos(), 2);
        assert_eq!(buf.finish(), "かな");
        assert_eq!(buf.raw_ascii(), "kana");
    }
}
