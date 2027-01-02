//! OS-agnostic UI action protocol types and X11/IBus keysym constants.
use serde::{Deserialize, Serialize};

pub use kaeru_engine::{compose_sticky_live_preview, InputStateSync, PreeditBuffer};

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
pub const IBUS_INPUT_HINT_HIDDEN_TEXT: u32 = 1 << 12;
pub const IBUS_INPUT_HINT_PRIVATE: u32 = 1 << 11;

pub(crate) const PAGE_SIZE: usize = 8;
pub(crate) const ZERO_QUERY_TTL_MS: u32 = 6000;

pub fn roman_to_kana(input: &str, finish: bool) -> String {
    kaeru_engine::romaji::roman_to_kana(input, finish)
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PreeditSpan {
    pub text: String,
    pub focused: bool,
    #[serde(default)]
    pub ghost: bool,
    /// Render active marked text without an underline (used for direct-mode English word
    /// composition so typo fixes and completions work identically on every host app without
    /// ever calling surrounding-text replacement APIs).
    #[serde(default)]
    pub no_underline: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PreeditView {
    pub visible: bool,
    pub text: String,
    pub cursor_chars: u32,
    pub spans: Vec<PreeditSpan>,
    /// Optional full-word label for below-caret micro-pills (e.g. `"humans"` when `text` is suffix `"ns"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ghost_display: Option<String>,
}

fn default_true() -> bool {
    true
}

fn is_zero_usize(v: &usize) -> bool {
    *v == 0
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LookupView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_id: Option<u64>,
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
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tabs: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero_usize")]
    pub active_tab: usize,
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
    /// Expected text immediately preceding the caret when `delete_surrounding_chars > 0`.
    /// Frontends verify this matches before deleting so mismatched offsets can NEVER wipe text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delete_expected_text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_id: Option<u64>,
    pub commit_text: Option<String>,
    pub preedit: PreeditView,
    pub lookup: LookupView,
    pub poll_after_ms: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll_id: Option<u64>,
    #[serde(default)]
    pub state: InputStateSync,
}

