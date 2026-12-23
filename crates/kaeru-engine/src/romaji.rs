//! Shared Pure-Rust Romaji-to-Kana converter and token-aligned tokenizer.
//!
//! Used by both `kaeru-ime` input bridges (`PreeditBuffer`) and `kaeru-engine` bilingual
//! mixed-sentence recovery (`typowotyekku` -> `typo` + `をちぇっく` -> `typoをチェック`).
use std::collections::HashMap;
use std::sync::OnceLock;

/// A single romaji-to-kana conversion token preserving exact raw ASCII provenance.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RomajiToken {
    /// Original ASCII keystroke slice (preserving case), e.g. `"po"`, `"t"`, `"wo"`, `"tye"`.
    pub raw: String,
    /// Converted kana (or unchanged ASCII character if unconverted).
    pub kana: String,
    /// True if this token remained an unconverted ASCII alphabetic character (e.g. `'t'`, `'y'` in `tyぽ`).
    pub is_dangling_ascii: bool,
}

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
        ("vya", "ゔゃ"),
        ("vyi", "ゔぃ"),
        ("vyu", "ゔゅ"),
        ("vye", "ゔぇ"),
        ("vyo", "ゔょ"),
        ("fa", "ふぁ"),
        ("fi", "ふぃ"),
        ("fe", "ふぇ"),
        ("fo", "ふぉ"),
        ("fya", "ふゃ"),
        ("fyi", "ふぃ"),
        ("fyu", "ふゅ"),
        ("fye", "ふぇ"),
        ("fyo", "ふょ"),
        ("fwa", "ふぁ"),
        ("fwi", "ふぃ"),
        ("fwu", "ふぅ"),
        ("fwe", "ふぇ"),
        ("fwo", "ふぉ"),
        ("ye", "いぇ"),
        ("yi", "い"),
        ("wu", "う"),
        ("wha", "うぁ"),
        ("whi", "うぃ"),
        ("whu", "う"),
        ("whe", "うぇ"),
        ("who", "うぉ"),
        ("tsa", "つぁ"),
        ("tsi", "つぃ"),
        ("tse", "つぇ"),
        ("tso", "つぉ"),
        ("tha", "てゃ"),
        ("thi", "てぃ"),
        ("thu", "てゅ"),
        ("the", "てぇ"),
        ("tho", "てょ"),
        ("dha", "でゃ"),
        ("dhi", "でぃ"),
        ("dhu", "でゅ"),
        ("dhe", "でぇ"),
        ("dho", "でょ"),
        ("twa", "とぁ"),
        ("twi", "とぃ"),
        ("twu", "とぅ"),
        ("twe", "とぇ"),
        ("two", "とぉ"),
        ("dwa", "どぁ"),
        ("dwi", "どぃ"),
        ("dwu", "どぅ"),
        ("dwe", "どぇ"),
        ("dwo", "どぉ"),
        ("qa", "くぁ"),
        ("qi", "くぃ"),
        ("qu", "くぅ"),
        ("qe", "くぇ"),
        ("qo", "くぉ"),
        ("kwa", "くぁ"),
        ("kwi", "くぃ"),
        ("kwu", "くぅ"),
        ("kwe", "くぇ"),
        ("kwo", "くぉ"),
        ("gwa", "ぐぁ"),
        ("gwi", "ぐぃ"),
        ("gwu", "ぐぅ"),
        ("gwe", "ぐぇ"),
        ("gwo", "ぐぉ"),
        ("ca", "か"),
        ("ci", "し"),
        ("cu", "く"),
        ("ce", "せ"),
        ("co", "こ"),
        ("xn", "ん"),
        ("she", "しぇ"),
        ("je", "じぇ"),
        ("che", "ちぇ"),
        // Fullwidth digits in Kana mode
        ("0", "０"),
        ("1", "１"),
        ("2", "２"),
        ("3", "３"),
        ("4", "４"),
        ("5", "５"),
        ("6", "６"),
        ("7", "７"),
        ("8", "８"),
        ("9", "９"),
        // Standard Japanese fullwidth punctuation & symbols
        ("-", "ー"),
        (",", "、"),
        (".", "。"),
        ("?", "？"),
        ("!", "！"),
        ("[", "「"),
        ("]", "」"),
        ("(", "（"),
        (")", "）"),
        ("{", "｛"),
        ("}", "｝"),
        ("<", "＜"),
        (">", "＞"),
        ("/", "・"),
        (":", "："),
        (";", "；"),
        ("~", "〜"),
        ("+", "＋"),
        ("=", "＝"),
        ("*", "＊"),
        ("@", "＠"),
        ("#", "＃"),
        ("$", "＄"),
        ("%", "％"),
        ("&", "＆"),
        ("^", "＾"),
        ("_", "＿"),
        ("|", "｜"),
        ("\\", "￥"),
        ("\"", "”"),
        ("`", "｀"),
        ("'", "’"),
        // Standard Mozc / azooKey z-symbol shortcuts
        ("zh", "←"),
        ("zj", "↓"),
        ("zk", "↑"),
        ("zl", "→"),
        ("z-", "〜"),
        ("z.", "…"),
        ("z,", "‥"),
        ("z/", "・"),
        ("z[", "『"),
        ("z]", "』"),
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
        for (vowel, small) in [("a", "ゃ"), ("u", "ゅ"), ("o", "ょ"), ("e", "ぇ")] {
            map.insert(format!("{prefix}{vowel}"), format!("{kana}{small}"));
        }
        if prefix.ends_with('y') {
            map.insert(format!("{prefix}i"), format!("{kana}ぃ"));
        }
    }
    let small_kana = [
        ("a", "ぁ"),
        ("i", "ぃ"),
        ("u", "ぅ"),
        ("e", "ぇ"),
        ("o", "ぉ"),
        ("ya", "ゃ"),
        ("yi", "ぃ"),
        ("yu", "ゅ"),
        ("ye", "ぇ"),
        ("yo", "ょ"),
        ("tu", "っ"),
        ("tsu", "っ"),
        ("wa", "ゎ"),
        ("ka", "ヵ"),
        ("ke", "ヶ"),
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

/// Editing inside a digraph (e.g. き|ゃ) separates two kana that shared one spelling.
/// Choose deterministically among aliases, preferring short forms and x-prefixed small kana.
pub(crate) fn single_kana_keys(ch: char) -> &'static str {
    let mut bytes = [0; 4];
    let kana = ch.encode_utf8(&mut bytes);
    romaji_map()
        .iter()
        .filter(|(_, value)| value.as_str() == kana)
        .map(|(key, _)| key.as_str())
        .min_by_key(|key| (key.len(), !key.starts_with('x'), *key))
        .expect("each half of a romaji digraph must also have its own spelling")
}

/// Tokenizes `input` into aligned `(raw, kana, is_dangling_ascii)` pieces.
pub fn tokenize_romaji(input: &str, finish: bool) -> Vec<RomajiToken> {
    let map = romaji_map();
    let chars: Vec<char> = input.chars().collect();
    let mut out = Vec::with_capacity(chars.len());
    let mut idx = 0;
    while idx < chars.len() {
        let rest_chars = &chars[idx..];
        let lower: Vec<char> = rest_chars.iter().map(|c| c.to_ascii_lowercase()).collect();
        if lower.len() >= 2 && lower[0] == 'n' && lower[1] == '\'' {
            out.push(RomajiToken {
                raw: rest_chars[..2].iter().collect(),
                kana: "ん".to_string(),
                is_dangling_ascii: false,
            });
            idx += 2;
            continue;
        }
        if lower.len() >= 2 && lower[0] == 'n' && lower[1] == 'n' {
            // Standard Japanese IME rule (JIS X 4063 / MS-IME / Mozc / Apple IME):
            // `nn` ALWAYS commits "ん" immediately and consumes both 'n's so
            // `sennyou` -> "せんよう" (専用), `rennai` -> "れんあい" (恋愛),
            // `honnyaku` -> "ほんやく" (翻訳), `konnnichiwa` -> "こんにちわ".
            out.push(RomajiToken {
                raw: rest_chars[..2].iter().collect(),
                kana: "ん".to_string(),
                is_dangling_ascii: false,
            });
            idx += 2;
            continue;
        }
        if lower[0] == 'n' {
            let next_ok = match lower.get(1) {
                Some(c) => !matches!(c, 'a' | 'i' | 'u' | 'e' | 'o' | 'y' | 'n'),
                None => true,
            };
            if next_ok && (lower.len() > 1 || finish) {
                out.push(RomajiToken {
                    raw: rest_chars[0].to_string(),
                    kana: "ん".to_string(),
                    is_dangling_ascii: false,
                });
                idx += 1;
                continue;
            }
        }
        if lower.len() >= 3 && lower[0] == 't' && lower[1] == 'c' && lower[2] == 'h' {
            out.push(RomajiToken {
                raw: rest_chars[0].to_string(),
                kana: "っ".to_string(),
                is_dangling_ascii: false,
            });
            idx += 1;
            continue;
        }
        if lower.len() >= 2
            && lower[0] == lower[1]
            && lower[0].is_ascii_alphabetic()
            && !matches!(lower[0], 'a' | 'i' | 'u' | 'e' | 'o' | 'n')
        {
            out.push(RomajiToken {
                raw: rest_chars[0].to_string(),
                kana: "っ".to_string(),
                is_dangling_ascii: false,
            });
            idx += 1;
            continue;
        }
        let mut found = false;
        let max_len = lower.len().min(4);
        for n in (1..=max_len).rev() {
            let candidate_key: String = lower[..n].iter().collect();
            if let Some(kana) = map.get(&candidate_key) {
                out.push(RomajiToken {
                    raw: rest_chars[..n].iter().collect(),
                    kana: kana.clone(),
                    is_dangling_ascii: false,
                });
                idx += n;
                found = true;
                break;
            }
        }
        if !found {
            let ch = rest_chars[0];
            out.push(RomajiToken {
                raw: ch.to_string(),
                kana: ch.to_string(),
                is_dangling_ascii: ch.is_ascii_alphabetic(),
            });
            idx += 1;
        }
    }
    out
}

/// Converts a romaji string to hiragana + fullwidth punctuation/digits.
pub fn roman_to_kana(input: &str, finish: bool) -> String {
    let tokens = tokenize_romaji(input, finish);
    let mut out = String::with_capacity(input.len() * 2);
    for t in tokens {
        out.push_str(&t.kana);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{romaji_map, roman_to_kana, single_kana_keys};

    #[test]
    fn digraphs_can_be_edited_one_kana_at_a_time() {
        for (raw, kana) in romaji_map() {
            let len = kana.chars().count();
            assert!(
                (1..=2).contains(&len),
                "update preedit spans for {raw} → {kana}"
            );
            if len == 2 {
                for ch in kana.chars() {
                    assert_eq!(
                        roman_to_kana(single_kana_keys(ch), true),
                        ch.to_string(),
                        "split {raw}"
                    );
                }
            }
        }
    }

    #[test]
    fn z_symbol_shortcuts_work_like_standard_ime() {
        assert_eq!(roman_to_kana("zh", false), "←");
        assert_eq!(roman_to_kana("zj", false), "↓");
        assert_eq!(roman_to_kana("zk", false), "↑");
        assert_eq!(roman_to_kana("zl", false), "→");
        assert_eq!(roman_to_kana("z-", false), "〜");
        assert_eq!(roman_to_kana("z.", false), "…");
        assert_eq!(roman_to_kana("z,", false), "‥");
        assert_eq!(roman_to_kana("z/", false), "・");
        assert_eq!(roman_to_kana("z[", false), "『");
        assert_eq!(roman_to_kana("z]", false), "』");
        assert_eq!(roman_to_kana("z[kokoro]z]", false), "『こころ」』");
    }
}
