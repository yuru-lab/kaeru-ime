use kaeru_engine::rewriters::{
    natural_calc_candidates, natural_date_candidates, run_rewriters, special_rewrite_candidates,
    weekday_sun0, RewriterConfig,
};
use kaeru_engine::{
    default_symbol_table, lookup_symbols, romaji::roman_to_kana, CandidateLayer, SymbolCategory,
};

#[test]
fn default_symbols_tsv_loads_cleanly_and_supports_runtime_extension() {
    let tbl = default_symbol_table();
    assert!(tbl.reading_count() >= 60, "count={}", tbl.reading_count());
    assert!(lookup_symbols("きごう").iter().any(|s| s == "※"));
    assert!(lookup_symbols("ぎりしゃ").iter().any(|s| s == "λ"));
    assert!(lookup_symbols("すうがく").iter().any(|s| s == "∞"));
    assert!(lookup_symbols("たんい").iter().any(|s| s == "℃"));
    assert!(lookup_symbols("ろーま").iter().any(|s| s == "Ⅳ"));
    assert!(lookup_symbols("けいせん").iter().any(|s| s == "┌"));
    assert!(lookup_symbols("やじるし").iter().any(|s| s == "⇒"));
    assert!(lookup_symbols("おんぷ").iter().any(|s| s == "♪"));
    assert!(lookup_symbols("ちぇっく").iter().any(|s| s == "✓"));

    let mut custom = tbl.clone();
    custom.extend_from_tsv("かえる\t🐸\tcustom\n");
    assert!(custom.lookup("かえる").iter().any(|s| s == "🐸"));

    let table =
        kaeru_engine::SymbolTable::from_tsv("まる\t○ ●\tshape\tマル えん\nえん\t● ◎\tshape\n");
    let en_texts: Vec<&str> = table.lookup("えん").iter().map(|e| e.text.as_str()).collect();
    let maru_texts: Vec<&str> = table.lookup("まる").iter().map(|e| e.text.as_str()).collect();
    assert_eq!(en_texts, ["○", "●", "◎"]);
    assert_eq!(maru_texts, ["○", "●"]);
    assert!(table.lookup("shape").is_empty());

    // Face emojis are retained on かお and categorized cleanly as Emoji
    let kao_syms = lookup_symbols("かお");
    assert_eq!(kao_syms.len(), 18, "all 18 face emojis retained on かお");
    assert!(kao_syms.iter().all(|e| e.category == SymbolCategory::Emoji));
    let kao_rewrites = run_rewriters("かお", &RewriterConfig::default());
    assert!(kao_rewrites
        .iter()
        .all(|(layer, _)| *layer == CandidateLayer::EmojiAndKaomoji));
    let maru_rewrites = run_rewriters("まる", &RewriterConfig::default());
    assert!(maru_rewrites
        .iter()
        .any(|(l, c)| *l == CandidateLayer::Symbols && c.text == "○"));
    assert!(maru_rewrites
        .iter()
        .any(|(l, c)| *l == CandidateLayer::EmojiAndKaomoji && c.text == "⭕"));
}

fn assert_symbol(reading: &str, expected: &str) {
    let candidates = special_rewrite_candidates(reading);
    assert!(
        candidates
            .iter()
            .any(|c| c.text == expected && c.source == "symbol"),
        "expected {expected:?} for {reading:?}, got {candidates:?}. Check data/symbols.tsv"
    );
}

#[test]
fn emoji_match_names_and_phrases_as_whole_candidates() {
    for (reading, expected) in [
        ("えもじ", "😀"),
        ("エモジ", "👍"),
        ("わらい", "😂"),
        ("ありがとう", "🙏"),
        ("おめでとう", "🎉"),
        ("おじぎ", "🙇"),
        ("おじぎ", "m(__)m"),
        ("ぴーす", "✌️"),
        ("はーと", "♡"),
        ("ハート", "❤️"),
        ("ためいき", "😮‍💨"),
        ("かぞく", "👨‍👩‍👧‍👦"),
        ("にほん", "🇯🇵"),
        ("ねこ", "🐱"),
        ("ひまわり", "🌻"),
        ("あめ", "🌧️"),
        ("おにぎり", "🍙"),
        ("さっかー", "⚽"),
        ("ろけっと", "🚀"),
        ("かめら", "📷"),
        ("ぷれぜんと", "🎁"),
    ] {
        assert_symbol(reading, expected);
    }
    assert!(lookup_symbols("ねこをかう").is_empty());
}

#[test]
fn circled_numbers_match_digits_and_spoken_readings() {
    let kana = [
        "ぜろ",
        "いち",
        "に",
        "さん",
        "よん",
        "ご",
        "ろく",
        "なな",
        "はち",
        "きゅう",
        "じゅう",
        "じゅういち",
        "じゅうに",
        "じゅうさん",
        "じゅうよん",
        "じゅうご",
        "じゅうろく",
        "じゅうなな",
        "じゅうはち",
        "じゅうきゅう",
        "にじゅう",
    ];
    let circles =
        "⓪①②③④⑤⑥⑦⑧⑨⑩⑪⑫⑬⑭⑮⑯⑰⑱⑲⑳㉑㉒㉓㉔㉕㉖㉗㉘㉙㉚㉛㉜㉝㉞㉟㊱㊲㊳㊴㊵㊶㊷㊸㊹㊺㊻㊼㊽㊾㊿";
    for (n, circle) in circles.chars().enumerate() {
        let digits = n.to_string();
        let wide = roman_to_kana(&digits, true);
        for reading in [Some(digits.as_str()), Some(&wide), kana.get(n).copied()]
            .into_iter()
            .flatten()
        {
            assert_symbol(reading, &circle.to_string());
            assert_symbol(&format!("まる{reading}"), &circle.to_string());
        }
    }
    for reading in ["01", "２０２６", "１かい", "まるいちご", "まる５１"] {
        assert!(
            lookup_symbols(reading).is_empty(),
            "unexpected symbol for {reading:?}, check whole-reading matches in data/symbols.tsv"
        );
    }
}

#[test]
fn common_names_offer_the_requested_symbol() {
    for (reading, expected) in [
        ("くろまるいち", "❶"),
        ("かっこに", "⑵"),
        ("（２０）", "⒇"),
        ("ろーま４", "Ⅳ"),
        ("マルイチ", "①"),
        ("まるしち", "⑦"),
        ("まるじゅうく", "⑲"),
        ("まるにじゅういち", "㉑"),
        ("ごじゅう", "㊿"),
        ("ろーますうじ", "Ⅻ"),
        ("かっこすうじ", "⑴"),
        ("くろまる", "●"),
        ("にじゅうまる", "◎"),
        ("くろさんかく", "▲"),
        ("しろしかく", "□"),
        ("ほしじるし", "★"),
        ("こめじるし", "※"),
        ("ゆうびんまーく", "〒"),
        ("みぎやじるし", "→"),
        ("さんてんりーだー", "…"),
        ("なかぐろ", "・"),
        ("すみつきかっこ", "【】"),
        ("あっとまーく", "@"),
        ("ふとうごう", "≠"),
        ("いじょう", "≧"),
        ("へいほうめーとる", "㎡"),
        ("きろぐらむ", "㎏"),
        ("せっし", "℃"),
        ("かぶしきがいしゃ", "㈱"),
        ("こぴーらいと", "©"),
        ("おす", "♂"),
        ("たす", "＋"),
        ("ひく", "−"),
        ("まる", "。"),
        ("さんかくけい", "△"),
        ("しかくけい", "□"),
        ("まるしー", "©"),
        ("まるかぶ", "㊑"),
        ("まるしゅく", "㊗"),
        ("いわい", "㊗"),
        ("まるうえ", "㊤"),
        ("まるした", "㊦"),
        ("まるげつ", "㊊"),
        ("まるか", "㊋"),
        ("まるすい", "㊌"),
        ("まるもく", "㊍"),
        ("まるきん", "㊎"),
        ("まるど", "㊏"),
        ("まるにち", "㊐"),
        ("うえむきやじるし", "↑"),
        ("ななめみぎした", "↘"),
        ("なみかっこ", "｛"),
        ("びっくりはてな", "⁉"),
        ("みりぐらむ", "㎎"),
        ("しーしー", "㏄"),
        ("でんわ", "℡"),
        ("げた", "〓"),
        ("おんぐすとろーむ", "Å"),
        ("へいせい", "㍻"),
    ] {
        assert_symbol(reading, expected);
    }
}

#[test]
fn every_punctuation_key_offers_its_ascii_form_in_japanese_input() {
    for key in ('!'..='~').filter(char::is_ascii_punctuation) {
        let ascii = key.to_string();
        assert_symbol(&roman_to_kana(&ascii, true), &ascii);
    }
}

#[test]
fn symbol_shortcuts_and_sequences_offer_related_forms() {
    for (keys, expected) in [
        ("zh", "⇐"),
        ("zj", "⇓"),
        ("zk", "⇑"),
        ("zl", "⇒"),
        ("z-", "~"),
        ("z.", "..."),
        ("z,", ".."),
        ("z/", "/"),
        ("z[", "「"),
        ("z]", "」"),
        ("z[z]", "「」"),
        ("->", "→"),
        ("<-", "←"),
        ("=>", "⇒"),
        ("<=", "⇐"),
        ("<->", "↔"),
        ("<=>", "⇔"),
        ("[]", "【】"),
        ("()", "()"),
        ("{}", "{}"),
        ("<>", "〈〉"),
        ("<<", "《"),
        (">>", "》"),
        ("/", "÷"),
        ("/=", "≠"),
        ("!=", "≠"),
        (">=", "≧"),
        ("<=", "≦"),
        ("+/-", "±"),
        ("~=", "≒"),
        ("==", "≡"),
        ("--", "―"),
        ("~~", "～～"),
        ("^2", "²"),
        ("%", "‰"),
        ("\\", "¥"),
        ("$", "€"),
        ("\"", "“"),
    ] {
        assert_symbol(&roman_to_kana(keys, true), expected);
    }
}

#[test]
fn symbols_offer_variants_for_whole_punctuation_readings() {
    for (reading, expected) in [
        ("・・・", "..."),
        ("・・・", "…"),
        ("。。。", "..."),
        ("…", "..."),
        ("・・", "‥"),
        ("？", "?"),
        ("！", "!"),
        ("！？", "!?"),
        ("？！", "⁈"),
        ("さんてん", "..."),
        ("->", "→"),
        ("<=>", "⇔"),
        ("!=", "≠"),
        ("/=", "≠"),
        ("°C", "℃"),
    ] {
        assert_symbol(reading, expected);
    }

    let mixed = special_rewrite_candidates("あ・・・");
    assert!(
        mixed.iter().all(|c| c.source != "symbol"),
        "expected no symbol for a partial match in あ・・・, got {mixed:?}. Check whole-reading lookup"
    );
}

#[test]
fn rewrites_era_symbols_and_dates() {
    let era = special_rewrite_candidates("2026");
    assert!(era.iter().any(|c| c.text == "令和8年"));
    assert!(era.iter().any(|c| c.text == "２０２６"));

    let sym = special_rewrite_candidates("やじるし");
    assert!(sym.iter().any(|c| c.text == "→"));

    let today = special_rewrite_candidates("きょう");
    assert!(today.iter().any(|c| c.text.contains('年') && c.text.contains('日')));

    let big_num = special_rewrite_candidates("1250000");
    assert!(big_num.iter().any(|c| c.text == "1,250,000"));
    assert!(big_num.iter().any(|c| c.text == "125万"));

    // Romaji-mode punctuated numeric / version / IP / time / decimal expressions
    let ver = special_rewrite_candidates("０。１。５");
    assert_eq!(ver.first().map(|c| c.text.as_str()), Some("0.1.5"));
    assert!(ver.iter().any(|c| c.text == "０．１．５"));

    let pi = special_rewrite_candidates("３。１４");
    assert_eq!(pi.first().map(|c| c.text.as_str()), Some("3.14"));

    let ip = special_rewrite_candidates("１９２。１６８。０。１");
    assert_eq!(ip.first().map(|c| c.text.as_str()), Some("192.168.0.1"));

    let time = special_rewrite_candidates("１０：３０");
    assert_eq!(time.first().map(|c| c.text.as_str()), Some("10:30"));

    let comma = special_rewrite_candidates("１、０００");
    assert_eq!(comma.first().map(|c| c.text.as_str()), Some("1,000"));

    let pct = special_rewrite_candidates("５０％");
    assert_eq!(pct.first().map(|c| c.text.as_str()), Some("50%"));

    // Trailing Japanese period after number must NOT be misparsed as a decimal
    assert!(special_rewrite_candidates("１０。").is_empty());

    // Romaji-mode explicit date & arithmetic (`１２・２５`, `１２８０＊１。１＝`)
    let romaji_date = natural_date_candidates("１２・２５", 2026, 11, 25, 9, 10);
    assert!(romaji_date.contains(&"12月25日(金)".to_string()));
    let romaji_calc = natural_calc_candidates("１２８０＊１。１＝");
    assert!(romaji_calc.contains(&"1408".to_string()));
}

#[test]
fn delegate_natural_date_explicit_weekday_and_calc() {
    assert_eq!(weekday_sun0(2026, 11, 25), 3); // 水
    let next_thu = natural_date_candidates("らいしゅうのもくようび", 2026, 11, 25, 9, 10);
    assert!(next_thu.contains(&"12月3日(木)".to_string()), "got {next_thu:?}");

    // Arbitrary explicit dates -> automatic weekday (2026-12-25 is Friday = 金)
    let xmas_md = natural_date_candidates("12/25", 2026, 11, 25, 9, 10);
    assert!(xmas_md.contains(&"12月25日(金)".to_string()), "got {xmas_md:?}");

    let xmas_jp = natural_date_candidates("12がつ25にち", 2026, 11, 25, 9, 10);
    assert!(xmas_jp.contains(&"12月25日(金)".to_string()), "got {xmas_jp:?}");

    let xmas_ymd = natural_date_candidates("2026/12/25", 2026, 11, 25, 9, 10);
    assert!(xmas_ymd.contains(&"2026年12月25日(金)".to_string()), "got {xmas_ymd:?}");
    assert!(xmas_ymd.contains(&"令和8年12月25日(金)".to_string()), "got {xmas_ymd:?}");

    // Leap year validation: 2026-02-29 invalid, 2028-02-29 valid (Tuesday = 火)
    assert!(natural_date_candidates("2026/2/29", 2026, 11, 25, 9, 10).is_empty());
    let leap = natural_date_candidates("2028/2/29", 2026, 11, 25, 9, 10);
    assert!(leap.contains(&"2028年2月29日(火)".to_string()), "got {leap:?}");

    // Time offsets
    let in_3h = natural_date_candidates("3じかんご", 2026, 11, 25, 9, 10);
    assert!(in_3h.contains(&"12:10".to_string()), "got {in_3h:?}");

    let in_3d = natural_date_candidates("みっかご", 2026, 11, 25, 9, 10);
    assert!(in_3d.contains(&"11月28日(土)".to_string()), "got {in_3d:?}");

    // Tax, discount, split-bill & arithmetic
    let tax = natural_calc_candidates("ぜいこみ1280");
    assert!(tax.contains(&"1,408円".to_string()), "got {tax:?}");

    let disc = natural_calc_candidates("20%びき3980");
    assert!(disc.contains(&"3,184円".to_string()), "got {disc:?}");

    let split = natural_calc_candidates("わりかん12500/4");
    assert!(split.contains(&"3,125円".to_string()), "got {split:?}");

    let expr = natural_calc_candidates("1280*1.1=");
    assert!(expr.contains(&"1408".to_string()), "got {expr:?}");
    assert!(expr.contains(&"1,408".to_string()), "got {expr:?}");

    // Explicit `12/25=` still evaluates as arithmetic when `=` is typed, while `12/25` stays date
    assert!(natural_calc_candidates("12/25").is_empty());
    assert!(natural_calc_candidates("12/25=").contains(&"0.48".to_string()));

    let parens = natural_calc_candidates("(1500+2500)/4");
    assert!(parens.contains(&"1000".to_string()), "got {parens:?}");

    assert!(natural_calc_candidates("10/0").is_empty());
}

#[test]
fn rewriter_plugins_respect_individual_on_off_toggles() {
    let def = RewriterConfig::default();

    // Developer plugins are OFF by default (zero noise for everyday users!)
    assert!(run_rewriters("えぽっく", &def).is_empty());
    assert!(run_rewriters("ゆーゆーあいでぃー", &def).is_empty());
    assert!(run_rewriters("0xff", &def).is_empty());
    assert!(!run_rewriters("1700000000", &def)
        .iter()
        .any(|(_, c)| c.source == "delegate_epoch"));

    // Turning OFF `symbols` disables ONLY symbols while keeping `calc` & `date_weekday` ON!
    let no_sym = RewriterConfig {
        symbols: false,
        ..def.clone()
    };
    assert!(run_rewriters("やじるし", &no_sym).is_empty());
    assert!(run_rewriters("まるいち", &no_sym).is_empty());
    assert!(run_rewriters("えもじ", &no_sym).is_empty());
    assert!(run_rewriters("ありがとう", &no_sym).is_empty());
    let digits = run_rewriters("１", &no_sym);
    assert!(digits.iter().any(|(_, c)| c.text == "1"));
    assert!(digits.iter().all(|(_, c)| c.text != "①"));
    let disabled = run_rewriters("・・・", &no_sym);
    assert!(
        disabled.is_empty(),
        "expected no rewrites for ・・・ with symbols off, got {disabled:?}. Check the symbol toggle"
    );
    assert!(!run_rewriters("ぜいこみ1280", &no_sym).is_empty());

    // Turning OFF `date_weekday` disables ONLY dates while keeping symbols ON!
    let no_date = RewriterConfig {
        date_weekday: false,
        ..def.clone()
    };
    assert!(run_rewriters("12/25", &no_date).is_empty());
    assert!(!run_rewriters("やじるし", &no_date).is_empty());

    // Developer plugins ON: Unix Epoch bidirectional, UUID v7/v4, Hex/Bin base conversion
    let dev = RewriterConfig {
        unix_epoch: true,
        uuid: true,
        base_convert: true,
        ..def
    };
    let ep_fwd = run_rewriters("えぽっく", &dev);
    assert!(ep_fwd.iter().any(|(_, c)| c.text.contains("+09:00")), "got {ep_fwd:?}");

    // 1700000000 UTC = 2023-11-14 22:13:20 UTC = 2023-11-15 07:13:20 JST (Wednesday = 水)
    let ep_rev = run_rewriters("1700000000", &dev);
    assert!(
        ep_rev.iter().any(|(_, c)| c.text == "2023-11-15 07:13:20 JST"),
        "got {ep_rev:?}"
    );
    assert!(
        ep_rev.iter().any(|(_, c)| c.text == "2023年11月15日(水) 07:13:20"),
        "got {ep_rev:?}"
    );

    let uuids = run_rewriters("ゆーゆーあいでぃー", &dev);
    assert_eq!(uuids.len(), 2);
    assert_eq!(uuids[0].1.text.len(), 36);
    assert_eq!(uuids[0].1.text.chars().nth(14), Some('7')); // UUID v7
    assert_eq!(uuids[1].1.text.chars().nth(14), Some('4')); // UUID v4

    let hex = run_rewriters("0xff", &dev);
    assert!(hex.iter().any(|(_, c)| c.text == "255"), "got {hex:?}");
    assert!(hex.iter().any(|(_, c)| c.text == "0b11111111"), "got {hex:?}");

    let bin = run_rewriters("0b101010", &dev);
    assert!(bin.iter().any(|(_, c)| c.text == "42"), "got {bin:?}");
    assert!(bin.iter().any(|(_, c)| c.text == "0x2A"), "got {bin:?}");
}

#[test]
fn japanese_counter_rewriter_covers_common_counters_without_false_positives() {
    let def = RewriterConfig::default();

    let nikai: Vec<String> = run_rewriters("にかい", &def).into_iter().map(|(_, c)| c.text).collect();
    assert_eq!(nikai, vec!["2回", "２回", "二回", "2階", "２階", "二階"]);

    let ikkai: Vec<String> = run_rewriters("いっかい", &def).into_iter().map(|(_, c)| c.text).collect();
    assert!(ikkai.contains(&"1回".to_string()) && ikkai.contains(&"一回".to_string()) && ikkai.contains(&"1階".to_string()), "got {ikkai:?}");

    let yonkai: Vec<String> = run_rewriters("よんかい", &def).into_iter().map(|(_, c)| c.text).collect();
    assert!(yonkai.contains(&"4回".to_string()) && yonkai.contains(&"四回".to_string()) && yonkai.contains(&"4階".to_string()), "got {yonkai:?}");

    let nikaime: Vec<String> = run_rewriters("にかいめ", &def).into_iter().map(|(_, c)| c.text).collect();
    assert!(nikaime.contains(&"2回目".to_string()) && nikaime.contains(&"２回目".to_string()) && nikaime.contains(&"二回目".to_string()), "got {nikaime:?}");

    let futari: Vec<String> = run_rewriters("ふたり", &def).into_iter().map(|(_, c)| c.text).collect();
    assert_eq!(futari, vec!["2人", "２人", "二人"]);

    let sanbon: Vec<String> = run_rewriters("さんぼん", &def).into_iter().map(|(_, c)| c.text).collect();
    assert_eq!(sanbon, vec!["3本", "３本", "三本"]);

    // Non-counter homophones (`しかい` = 司会/視界, `くかい` = 句会, `きかい` = 機械) must NOT misfire!
    assert!(run_rewriters("しかい", &def).is_empty());
    assert!(run_rewriters("くかい", &def).is_empty());
    assert!(run_rewriters("きかい", &def).is_empty());
}

#[test]
fn only_explicit_digits_prioritize_the_primary_counter_form() {
    let cfg = RewriterConfig::default();
    let check = |reading: &str, expected: &str| {
        let candidates = run_rewriters(reading, &cfg);
        let preferred: Vec<_> = candidates
            .iter()
            .filter(|(layer, c)| {
                *layer == CandidateLayer::ExplicitDelegate && c.source == "delegate_number"
            })
            .map(|(_, c)| c.text.as_str())
            .collect();
        assert_eq!(
            preferred,
            [expected],
            "check priority for {reading}: {candidates:?}"
        );
    };
    for hour in 0..=24 {
        check(&format!("{hour}じ"), &format!("{hour}時"));
    }
    for (reading, expected) in [
        ("５じ", "5時"),
        ("１2じかん", "12時間"),
        ("5かい", "5回"),
        ("5まい", "5枚"),
        ("５びょう", "5秒"),
        ("1にん", "1人"),
        ("２にんめ", "2人目"),
        ("６ぽん", "6本"),
        ("10ぷん", "10分"),
        ("3ばい", "3倍"),
    ] {
        check(reading, expected);
    }
    let forms = |reading: &str| {
        run_rewriters(reading, &cfg)
            .into_iter()
            .map(|(_, c)| c.text)
            .collect::<Vec<_>>()
    };
    assert_eq!(forms("５じ"), ["5時", "５時", "五時"]);
    assert_eq!(
        forms("3ばい"),
        ["3倍", "３倍", "三倍", "3杯", "３杯", "三杯"]
    );
    assert_eq!(forms("2ばい"), ["2倍", "２倍", "二倍"]);
    let kana = run_rewriters("ごじ", &cfg);
    assert!(kana.iter().any(|(_, c)| c.text == "5時"));
    assert!(
        kana.iter()
            .all(|(layer, c)| *layer == CandidateLayer::ContextualAltsAndRewrites && c.source == "rewriter"),
        "check kana priority: {kana:?}"
    );
    for reading in [
        "5ごじ",
        "05じ",
        "＋5じ",
        "25じ",
        "13がつ",
        "5ぽん",
        "4294967296じ",
        "ににんめ",
    ] {
        let candidates = run_rewriters(reading, &cfg);
        assert!(
            candidates.is_empty(),
            "unexpected rewrites for {reading}, check prefix and range: {candidates:?}"
        );
    }
    let disabled = RewriterConfig {
        number_format: false,
        ..cfg
    };
    assert!(run_rewriters("５じ", &disabled).is_empty());
}
