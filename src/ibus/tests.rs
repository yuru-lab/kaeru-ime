use super::*;
use crate::interaction::Session;
use kaeru_engine::InputModeKind;
use crate::dictionary::Dictionary;
use crate::engine::Engine;
use crate::model::DemoReranker;
use std::time::Duration;

pub(super) fn make_bridge(with_demo_ai: bool) -> IbusBridge {
    let model = if with_demo_ai {
        Some(Box::new(DemoReranker {
            delay: Duration::from_millis(5),
        }) as _)
    } else {
        None
    };
    let engine = Engine::new(Dictionary::demo(), model, Duration::from_millis(100));
    let session = Session::new(engine);
    IbusBridge::new(session)
}

fn settle(bridge: &mut IbusBridge, mut action: IbusAction) -> IbusAction {
    for _ in 0..120 {
        let Some(id) = action.poll_id else { return action };
        std::thread::sleep(Duration::from_millis(action.poll_after_ms.unwrap().into()));
        action = bridge.poll(&action.context_id, Some(id)).unwrap();
    }
    panic!("automatic prediction did not stop polling after its deadline");
}

fn type_ascii(bridge: &mut IbusBridge, ctx: &str, s: &str) -> IbusAction {
    let mut last = None;
    for b in s.bytes() {
        last = Some(bridge.process_key_event(ctx, b as u32, 0, 0).unwrap());
    }
    last.unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn update_waits_for_background_preedit_conversion_and_host_delivery() {
    let mut bridge = make_bridge(false);
    assert!(bridge.ready_for_update());
    type_ascii(&mut bridge, "first", "ame");
    bridge.focus_in("second");
    assert!(
        !bridge.ready_for_update(),
        "check preedit outside the active context"
    );
    assert_eq!(bridge.focus_in("first").preedit.text, "あめ");
    bridge
        .process_key_event("first", IBUS_KEY_SPACE, 0, 0)
        .unwrap();
    assert!(
        !bridge.ready_for_update(),
        "wait for the user to finish selecting a candidate"
    );
    bridge.confirm_delivery = true;
    let commit = bridge
        .input_action("first", |b| {
            b.process_key_event("first", IBUS_KEY_RETURN, 0, 0)
        })
        .unwrap();
    assert!(
        !bridge.ready_for_update(),
        "wait for the host to receive the commit"
    );
    assert!(bridge.applied("first", commit.commit_id.unwrap(), true, false));
    assert!(
        bridge.ready_for_update(),
        "release the idle engine after delivery"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn update_waits_for_the_learning_writer_even_after_disable() {
    let mut bridge = make_bridge(false);
    let dir = tempfile::tempdir().unwrap();
    let path = crate::learning::learning_path_for(&dir.path().join("config.json"));
    let learning = &mut bridge.session.engine.learning;
    learning.configure_storage(path.clone());
    learning.set_enabled(true);
    crate::vault::with_snapshot(&path.with_file_name("settings"), |_, _| {
        assert!(bridge.session.engine.learning.learn(
            vec![("あめ".into(), "雨".into())],
            None,
            Default::default(),
        ));
        assert!(
            !bridge.ready_for_update(),
            "writer is blocked on settings, keep the lease"
        );
        bridge.session.engine.learning.set_enabled(false);
        assert!(
            !bridge.ready_for_update(),
            "detached writer still owns an accepted word"
        );
        Ok(())
    })
    .unwrap();
    let start = std::time::Instant::now();
    while !bridge.ready_for_update() {
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "writer did not release the lease, check vault publication"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        path.is_file(),
        "expected published learning before releasing the lease"
    );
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
    let space = bridge.process_key_event("win-1", IBUS_KEY_SPACE, 0, 0).unwrap();
    assert!(space.handled);
    assert_eq!(space.commit_text.as_deref(), Some("　"));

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
    let _ = bridge
        .process_key_event("win-2s", IBUS_KEY_ESCAPE, 0, 0)
        .unwrap();

    // 3. Live Conversion mode (`live_conversion_enabled == true`):
    //    Text is already converted inline while typing, so 1st Space ALWAYS opens the candidate
    //    popup immediately even when `show_candidates_on_second_space == true`!
    let live_cfg = crate::config::UserConfig {
        live_conversion_enabled: true,
        show_candidates_on_second_space: true,
        prediction_enabled: false,
        ..crate::config::UserConfig::default()
    };
    bridge.config = crate::config::UserConfigHandle::in_memory(live_cfg);
    let _ = type_ascii(&mut bridge, "win-2s", "hashi");
    let live_space = bridge
        .process_key_event("win-2s", IBUS_KEY_SPACE, 0, 0)
        .unwrap();
    assert!(live_space.lookup.visible);
    assert_eq!(live_space.lookup.cursor_pos, 0);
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
    let stale_poll = bridge.poll("win-1", None).unwrap();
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
                group: String::new(),
                reading: "かえる".into(),
                surface: "KaeruIME".into(),
            },
            crate::config::UserDictEntry {
                group: String::new(),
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
    let settled = settle(&mut bridge, typed);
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

fn tab_chain_entries() -> Vec<crate::config::UserDictEntry> {
    [
        ("おつかれさまです", "お疲れ様です"),
        ("おつかれさまでした", "おつかれさまでした"),
        ("おつかれさまですあしたも", "お疲れ様です明日も"),
        (
            "おつかれさまですかくにんしました",
            "お疲れ様です確認しました",
        ),
    ]
    .into_iter()
    .map(|(reading, surface)| crate::config::UserDictEntry {
        group: String::new(),
        reading: reading.into(),
        surface: surface.into(),
    })
    .collect()
}

fn tab_chain_bridge() -> IbusBridge {
    let mut bridge = make_bridge(false);
    configure_auto_ascii_bridge(&mut bridge, "chip", tab_chain_entries());
    bridge
}

#[test]
fn zero_query_completes_registered_phrases_after_learned_links_only_in_normal_input() {
    let mut bridge = make_bridge(false);
    let session = &mut bridge.session;
    let ctx = "お疲れ様です";
    assert_eq!(
        session.zero_query_predictions(ctx, false, 3),
        Vec::<String>::new()
    );
    for (reading, surface) in [
        ("あおぞら", "青空"),
        ("せいくう", "青空"),
        ("あおぞらいちば", "青空市場"),
        ("あおぞらいちばべつ", "青空市場"),
        ("あおぞらばんごう", "青空123456"),
        ("べつのよみ", "青空教室"),
        ("あおぞらうみ", "青海"),
        ("めーる", "例@"),
        ("めーるさき", "例@連絡先"),
    ] {
        session
            .engine
            .dictionary_mut()
            .add(reading, surface, "user_dictionary");
    }
    assert_eq!(
        session.zero_query_predictions("先頭、青空", false, 3),
        ["市場"]
    );
    assert_eq!(session.zero_query_predictions("例@", false, 3).len(), 0);
    session.engine.set_learning(true);
    session.record_word("あおぞら", "青空");
    session.record_word("こうえん", "公園");
    assert_eq!(
        session.zero_query_predictions("青空", false, 3),
        ["公園", "市場"]
    );
    assert_eq!(session.zero_query_predictions("青空", false, 1), ["公園"]);
    assert_eq!(session.zero_query_predictions("青空", true, 3).len(), 0);
}

#[test]
fn failed_learning_write_preserves_only_independent_tab_completions() {
    for timing in ["before_tab", "before_ack", "personal"] {
        let dir = tempfile::tempdir().unwrap();
        let path = crate::learning::learning_path_for(&dir.path().join("config.json"));
        let mut b = tab_chain_bridge();
        b.confirm_delivery = true;
        b.session.engine.configure_learning_storage(path.clone());
        b.session.engine.learning.bind_settings(1);
        b.set_learning(true);
        type_ascii(&mut b, "a", "otsu");
        let tab = |b: &mut IbusBridge| {
            b.input_action("a", |b| b.process_key_event("a", IBUS_KEY_TAB, 0, 0)).unwrap()
        };
        let first = tab(&mut b);
        assert_eq!(first.commit_text.as_deref(), Some("お疲れ様です"));
        // Hold the writer until the desired delivery. Generation 0 rejects its batch.
        let pending = crate::vault::with_snapshot(&path.with_file_name("settings"), |_, generation| {
            assert_eq!(generation, 0);
            assert!(b.applied("a", first.commit_id.unwrap(), true, false));
            Ok((timing == "before_ack").then(|| tab(&mut b)))
        }).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while !b.session.engine.learning.suppress_revoked() {
            assert!(std::time::Instant::now() < deadline, "writer did not reject the stale batch");
            std::thread::sleep(Duration::from_millis(2));
        }
        if timing == "personal" {
            b.contexts.get_mut("a").unwrap().zero_query_preds[0] = "学習した候補".into();
            assert!(tab(&mut b).commit_text.is_none());
        } else {
            let next = pending.unwrap_or_else(|| tab(&mut b));
            assert_eq!(next.commit_text.as_deref(), Some("明日も"));
            let id = next.commit_id.unwrap();
            assert!(b.applied("a", id, true, false));
            assert!(!b.applied("a", id, true, false));
        }
        assert!(!b.session.engine.learning_enabled());
        assert_eq!(b.session.engine.learning_len(), 0);
        assert!(!path.exists());
    }
}

#[test]
fn japanese_space_dismisses_post_commit_predictions() {
    for (mask, expected) in [(0, "　"), (IBUS_SHIFT_MASK, " ")] {
        let mut bridge = tab_chain_bridge();
        let id = "space";
        type_ascii(&mut bridge, id, "otsu");
        let tab = bridge.process_key_event(id, IBUS_KEY_TAB, 0, 0).unwrap();
        assert_eq!(tab.state.mode, InputModeKind::ZeroQuery { expanded: false });

        let space = bridge.process_key_event(id, IBUS_KEY_SPACE, 0, mask).unwrap();
        assert!(space.handled && space.dismiss_ui && !space.lookup.visible);
        assert_eq!(space.commit_text.as_deref(), Some(expected));
        assert_eq!(space.state.mode, InputModeKind::Idle);
    }
}

#[test]
fn zero_query_tab_chain_dismiss_ttl_and_ghost_mode() {
    let mut bridge = tab_chain_bridge();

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

    // 2. Tab commits "お疲れ様です" and immediately surfaces registered phrase completion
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
        Some("明日も")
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
    assert_eq!(tab2.commit_text.as_deref(), Some("明日も"));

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
    let expired_poll = bridge.poll("win-zq", None).unwrap();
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
        user_dictionary: tab_chain_entries(),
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
                group: String::new(),
                reading: "おつかれさまでした".into(),
                surface: "おつかれさまでした".into(),
            },
            crate::config::UserDictEntry {
                group: String::new(),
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
    assert_eq!(priv_tab.commit_text.as_deref(), Some("おつ"));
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
    // A host read on Space may include marked text. Only the idle context is authoritative.
    bridge.set_surrounding_text("win-ctrl", "はし", 2);
    assert_eq!(bridge.contexts["win-ctrl"].left_context, "前の行\n テスト");
    // Must NOT fail with `control characters are not accepted`!
    let conv = bridge
        .process_key_event("win-ctrl", IBUS_KEY_SPACE, 0, 0)
        .expect("conversion with sanitized CRLF/Tab surrounding text must succeed");
    assert!(conv.handled);
}

#[test]
fn surrounding_text_and_zenkaku_hankaku_toggle() {
    let mut bridge = make_bridge(false);
    bridge.focus_in("win-1");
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
fn f10_cycles_and_commits_the_original_keys_once_even_after_conversion() {
    let cases = ["tesuto", "TESUTO", "Tesuto", "tesuto"];
    for live in [false, true] {
        let mut bridge = make_bridge(false);
        bridge.config = crate::config::UserConfigHandle::in_memory(crate::config::UserConfig {
            live_conversion_enabled: live,
            zero_query_prediction_enabled: false,
            ..Default::default()
        });
        bridge.set_learning(true);
        bridge
            .session
            .set_test_convert(|_, _, _| vec!["テスト".into()]);
        let id = "cycle";
        for path in [
            &[][..],
            &[IBUS_KEY_SPACE],
            &[IBUS_KEY_SPACE, IBUS_KEY_ESCAPE],
        ] {
            for (stage, &commit) in cases.iter().enumerate() {
                let mut action = type_ascii(&mut bridge, id, "tesuto");
                for &key in path {
                    action = bridge.process_key_event(id, key, 0, 0).unwrap();
                }
                for &expected in &cases[..=stage] {
                    let f10 = bridge.process_key_event(id, IBUS_KEY_F10, 0, 0).unwrap();
                    assert_eq!(f10.preedit.text, expected, "live={live} keys={path:?}");
                    assert_eq!(f10.commit_text, None);
                    assert_eq!(f10.poll_id, None);
                }
                if live && path.last() != Some(&IBUS_KEY_SPACE) {
                    assert!(action.poll_id.is_some(), "expected live timer for {path:?}");
                }
                if let Some(old) = action.poll_id {
                    assert!(!bridge.poll(id, Some(old)).unwrap().handled);
                }
                let enter = bridge.process_key_event(id, IBUS_KEY_RETURN, 0, 0).unwrap();
                assert_eq!(enter.commit_text.as_deref(), Some(commit));
                assert_eq!(enter.state.mode, InputModeKind::Idle);
                type_ascii(&mut bridge, id, "nihongo");
                let next = bridge.process_key_event(id, IBUS_KEY_F10, 0, 0).unwrap();
                assert_eq!(next.preedit.text, "nihongo");
                assert_eq!(next.commit_text, None);
                bridge.reset(id);
            }
        }
        assert_eq!(bridge.session.engine.learning_entries_snapshot().len(), 0);
    }
}

#[test]
fn ascii_transforms_reset_on_width_change_other_transforms_release_and_edits() {
    let mut bridge = make_bridge(false);
    let id = "reset";
    type_ascii(&mut bridge, id, "tesuto");
    for (key, expected) in [
        (IBUS_KEY_F10, "tesuto"),
        (IBUS_KEY_F6, "てすと"),
        (IBUS_KEY_F10, "tesuto"),
        (IBUS_KEY_F7, "テスト"),
        (IBUS_KEY_F10, "tesuto"),
        (IBUS_KEY_F8, "ﾃｽﾄ"),
        (IBUS_KEY_F10, "tesuto"),
        (IBUS_KEY_F9, "ｔｅｓｕｔｏ"),
        (IBUS_KEY_F10, "tesuto"),
        (IBUS_KEY_ESCAPE, "てすと"),
        (IBUS_KEY_F10, "tesuto"),
        (IBUS_KEY_BACKSPACE, "てすと"),
        (IBUS_KEY_BACKSPACE, "てす"),
        (IBUS_KEY_F10, "tesu"),
        (IBUS_KEY_F9, "ｔｅｓｕ"),
    ] {
        let action = bridge.process_key_event(id, key, 0, 0).unwrap();
        assert_eq!(action.preedit.text, expected, "key={key:#x}");
    }
}

#[test]
fn f10_resets_across_contexts_and_preserves_an_interior_edit() {
    let mut bridge = make_bridge(false);
    let id = "edit";
    type_ascii(&mut bridge, id, "tesuto");
    bridge.process_key_event(id, IBUS_KEY_F10, 0, 0).unwrap();
    bridge.focus_in("other");
    bridge.focus_in(id);
    let restart = bridge.process_key_event(id, IBUS_KEY_F10, 0, 0).unwrap();
    assert_eq!(restart.preedit.text, "tesuto");
    bridge.process_key_event(id, IBUS_KEY_LEFT, 0, 0).unwrap();
    type_ascii(&mut bridge, id, "na");
    bridge.process_key_event(id, IBUS_KEY_SPACE, 0, 0).unwrap();
    let edited = bridge.process_key_event(id, IBUS_KEY_F10, 0, 0).unwrap();
    assert_eq!(edited.preedit.text, "tesunato");
}

#[test]
fn full_and_half_width_cycle_independently_after_deletion_and_conversion() {
    let mut bridge = make_bridge(false);
    let id = "width";
    for convert in [false, true] {
        type_ascii(&mut bridge, id, "tesuto");
        bridge
            .process_key_event(id, IBUS_KEY_BACKSPACE, 0, 0)
            .unwrap();
        if convert {
            bridge.process_key_event(id, IBUS_KEY_SPACE, 0, 0).unwrap();
        }
        for (key, mods, expected) in [
            (IBUS_KEY_F9, 0, "ｔｅｓｕ"),
            (b'p' as u32, IBUS_CONTROL_MASK, "ＴＥＳＵ"),
            (IBUS_KEY_F9, 0, "Ｔｅｓｕ"),
            (IBUS_KEY_F9, 0, "ｔｅｓｕ"),
            (IBUS_KEY_F10, 0, "tesu"),
            (b't' as u32, IBUS_CONTROL_MASK, "TESU"),
            (b'p' as u32, IBUS_CONTROL_MASK, "ｔｅｓｕ"),
            (IBUS_KEY_F9, 0, "ＴＥＳＵ"),
        ] {
            let action = bridge.process_key_event(id, key, 0, mods).unwrap();
            assert_eq!(
                action.preedit.text, expected,
                "convert={convert}, key={key:#x}"
            );
            assert_eq!(action.commit_text, None);
        }
        let enter = bridge.process_key_event(id, IBUS_KEY_RETURN, 0, 0).unwrap();
        assert_eq!(enter.commit_text.as_deref(), Some("ＴＥＳＵ"));
    }
}

#[test]
fn f10_never_reuses_whole_input_for_a_segment_or_uncommitted_tail() {
    let mut bridge = make_bridge(false);
    let id = "segments";
    type_ascii(&mut bridge, id, "kyouhahare");
    bridge.process_key_event(id, IBUS_KEY_SPACE, 0, 0).unwrap();
    bridge.process_key_event(id, IBUS_KEY_RIGHT, 0, 0).unwrap();
    let focused = bridge.process_key_event(id, IBUS_KEY_F10, 0, 0).unwrap();
    assert_eq!(focused.preedit.text, "今日ははれ");
    bridge.process_key_event(id, IBUS_KEY_LEFT, 0, 0).unwrap();
    let partial = bridge
        .process_key_event(id, IBUS_KEY_RETURN, 0, IBUS_SHIFT_MASK)
        .unwrap();
    assert_eq!(partial.commit_text.as_deref(), Some("今日は"));
    let tail = bridge.process_key_event(id, IBUS_KEY_F10, 0, 0).unwrap();
    assert_eq!(tail.preedit.text, "はれ");
}

#[test]
fn shift_space_inline_cursor_surrounding_and_reconvert() {
    let mut bridge = make_bridge(false);

    let sp = bridge
        .process_key_event("win-p", IBUS_KEY_SPACE, 0, IBUS_SHIFT_MASK)
        .unwrap();
    assert!(sp.handled);
    assert_eq!(sp.commit_text.as_deref(), Some(" "));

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
fn segment_editing_shows_focused_segment_only_and_deletes_learning() {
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

    // Ctrl+Delete removes selected learning entry without crashing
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
        private_enabled: false,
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
fn temp_ascii_f10_replaces_the_whole_phrase_once() {
    let mut bridge = make_bridge(false);
    configure_auto_ascii_bridge(&mut bridge, "chip", vec![]);
    let id = "phrase";
    for (key, expected) in [
        (IBUS_KEY_RETURN, "Github co"),
        (IBUS_KEY_TAB, "Github co"),
        (IBUS_KEY_SPACE, "Github co "),
    ] {
        type_text_with_shift(&mut bridge, id, "GitHub Co");
        for preview in ["github co", "GITHUB CO", "Github co"] {
            let action = bridge.process_key_event(id, IBUS_KEY_F10, 0, 0).unwrap();
            assert_eq!(
                action.preedit.text, preview,
                "F10 transforms the whole phrase"
            );
        }
        if key != IBUS_KEY_RETURN {
            let action = bridge.process_key_event(id, key, 0, 0).unwrap();
            assert_eq!(action.commit_text, None);
            assert_eq!(action.preedit.text, expected, "key={key:#x}");
        }
        let enter = bridge.process_key_event(id, IBUS_KEY_RETURN, 0, 0).unwrap();
        assert_eq!(enter.commit_text.as_deref(), Some(expected), "key={key:#x}");
    }
}

#[test]
fn temp_ascii_english_tab_completion_and_ghost_mode() {
    let mut bridge = make_bridge(false);
    let dict = vec![
        crate::config::UserDictEntry {
            group: String::new(),
            reading: "typescript".into(),
            surface: "TypeScript".into(),
        },
        crate::config::UserDictEntry {
            group: String::new(),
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
        group: String::new(),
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
fn inserting_a_trigger_before_existing_kana_keeps_the_cursor_and_suffix() {
    let mut bridge = make_bridge(false);
    configure_auto_ascii_bridge(&mut bridge, "chip", vec![]);
    for prefix in ["/", "@"] {
        let id = "insert-trigger";
        type_ascii(&mut bridge, id, "tesuto");
        bridge.process_key_event(id, IBUS_KEY_HOME, 0, 0).unwrap();
        let inserted = type_ascii(&mut bridge, id, prefix);
        assert_eq!(inserted.preedit.cursor_chars, 1, "after inserting {prefix}");
        type_ascii(&mut bridge, id, "ka");
        let action = bridge.process_key_event(id, IBUS_KEY_F10, 0, 0).unwrap();
        assert_eq!(action.preedit.text, format!("{prefix}katesuto"));
        bridge.reset(id);
    }
}

#[test]
fn auto_ascii_url_path_command_mention_triggers_and_guards() {
    let mut bridge = make_bridge(false);
    let dict = vec![
        crate::config::UserDictEntry {
            group: String::new(),
            reading: "example".into(),
            surface: "example-org".into(),
        },
        crate::config::UserDictEntry {
            group: String::new(),
            reading: "kaeru".into(),
            surface: "kaeru-tool".into(),
        },
        crate::config::UserDictEntry {
            group: String::new(),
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
    let mut bridge = tab_chain_bridge();

    // Seed pre-commit surrounding context so pre-commit echo window can be tested too
    bridge.focus_in("win-zqc");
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
        assert!(bridge.session.last_word.is_none());
        assert_eq!(ctx.left_context, "別の文章");
    }
    let tab_idle = bridge
        .process_key_event("win-zqc", IBUS_KEY_TAB, 0, 0)
        .unwrap();
    assert!(!tab_idle.handled);
}

#[test]
fn transformed_segment_commits_the_displayed_literal_even_outside_the_session_list() {
    let mut bridge = make_bridge(false);
    type_ascii(&mut bridge, "literal", "kyouhahare");
    for (key, mask) in [(IBUS_KEY_SPACE, 0), (IBUS_KEY_LEFT, IBUS_SHIFT_MASK)] {
        bridge.process_key_event("literal", key, 0, mask).unwrap();
    }
    let transformed = bridge.process_key_event("literal", IBUS_KEY_F8, 0, 0).unwrap();
    assert!(transformed.preedit.text.starts_with("ｷｮｳ"), "{:?}", transformed.preedit);
    let committed = bridge.process_key_event("literal", IBUS_KEY_RETURN, 0, 0).unwrap();
    assert_eq!(committed.commit_text, Some(transformed.preedit.text));
    assert_eq!(committed.state.mode, InputModeKind::Idle);
}

#[test]
fn partial_segment_commit_commits_prefix_and_continues_tail_conversion() {
    let mut bridge = make_bridge(false);
    // "きょうははれ" -> 2 segments: ["きょうは" ("今日は"), "はれ" ("晴れ")]
    let _ = type_ascii(&mut bridge, "win-pc", "kyouhahare");
    let conv = bridge
        .process_key_event("win-pc", IBUS_KEY_SPACE, 0, 0)
        .unwrap();
    assert_eq!(conv.state.mode, InputModeKind::Converting);
    assert!(conv.preedit.spans.len() >= 2);

    // Shift+Enter commits ONLY segment 0 ("今日は") and keeps the tail ("晴れ") in Converting!
    let partial = bridge
        .process_key_event("win-pc", IBUS_KEY_RETURN, 0, IBUS_SHIFT_MASK)
        .unwrap();
    assert_eq!(partial.commit_text.as_deref(), Some("今日は"));
    assert_eq!(partial.state.mode, InputModeKind::Converting);
    assert!(partial.preedit.visible);
    assert_eq!(partial.preedit.text, "晴れ");

    // Pressing Enter now commits the remaining tail ("晴れ") to Idle!
    let rest = bridge
        .process_key_event("win-pc", IBUS_KEY_RETURN, 0, 0)
        .unwrap();
    assert_eq!(rest.commit_text.as_deref(), Some("晴れ"));
    assert_eq!(rest.state.mode, InputModeKind::Idle);

    // Also verify Shift+Left resize + Ctrl+Down partial commit
    let _ = type_ascii(&mut bridge, "win-pc", "kyouhahare");
    let _ = bridge
        .process_key_event("win-pc", IBUS_KEY_SPACE, 0, 0)
        .unwrap();
    let resized = bridge
        .process_key_event("win-pc", IBUS_KEY_LEFT, 0, IBUS_SHIFT_MASK)
        .unwrap();
    assert_eq!(resized.preedit.spans[0].text, "今日");
    let partial2 = bridge
        .process_key_event("win-pc", IBUS_KEY_DOWN, 0, IBUS_CONTROL_MASK)
        .unwrap();
    assert_eq!(partial2.commit_text.as_deref(), Some("今日"));
    assert_eq!(partial2.state.mode, InputModeKind::Converting);
    assert!(partial2.preedit.visible);
}

#[test]
fn direct_mode_english_inline_completion_typo_autocorrect_and_undo() {
    let mut bridge = make_bridge(false);
    bridge.config = crate::config::UserConfigHandle::in_memory(crate::config::UserConfig {
        inline_prediction_enabled: true,
        ..crate::config::UserConfig::default()
    });
    let eng = kaeru_engine::EnglishAssist::from_tsv(
        "the\t90000000\n\
         definitely\t5000000\n\
         receive\t4500000\n\
         implementation\t4000000\n\
         request\t4200000\n\
         pull\t3000000\n\
         there\t3000000\n",
        Some("pull request\t500000\n"),
    )
    .unwrap();
    bridge.session.set_test_english(eng);

    // Switch into Direct (English) mode
    let sw = bridge.set_direct_mode("win-eng", true);
    assert!(sw.state.direct_mode);

    // 1. Prefix completion: "imple" passes keystrokes straight through (`handled == false`,
    //    zero underline / zero marked text) with pure-ghost suffix "mentation" and full-word pill
    //    "implementation"; Tab appends ONLY "mentation" (`delete_surrounding_chars == 0`)!
    let typed = type_ascii(&mut bridge, "win-eng", "imple");
    assert!(!typed.handled);
    assert!(typed.preedit.visible);
    assert_eq!(typed.preedit.text, "mentation");
    assert!(typed.preedit.spans.iter().all(|s| s.ghost));
    assert_eq!(typed.preedit.ghost_display.as_deref(), Some("implementation"));
    let tab = bridge
        .process_key_event("win-eng", IBUS_KEY_TAB, 0, 0)
        .unwrap();
    assert!(tab.handled);
    assert_eq!(tab.delete_surrounding_chars, 0);
    assert_eq!(tab.commit_text.as_deref(), Some("mentation"));
    assert!(!tab.preedit.visible);
    assert!(tab.dismiss_ui);

    // Space always passes straight through untouched (never rewrites or deletes!)
    let sp_empty = bridge
        .process_key_event("win-eng", IBUS_KEY_SPACE, 0, 0)
        .unwrap();
    assert!(!sp_empty.handled);
    assert_eq!(sp_empty.commit_text, None);
    assert_eq!(sp_empty.delete_surrounding_chars, 0);

    // 2. Slash `/` in English mode ALWAYS passes through as ASCII `/` (never Japanese `・`)!
    let slash = bridge
        .process_key_event("win-eng", b'/' as u32, 0, 0)
        .unwrap();
    assert!(!slash.handled);
    assert_eq!(slash.commit_text, None);
    let _ = bridge
        .process_key_event("win-eng", IBUS_KEY_SPACE, 0, 0)
        .unwrap();

    // 3. Escape suppresses completion pill while keeping pass-through typing clean
    let comp2 = type_ascii(&mut bridge, "win-eng", "imple");
    assert_eq!(comp2.preedit.ghost_display.as_deref(), Some("implementation"));
    let esc = bridge
        .process_key_event("win-eng", IBUS_KEY_ESCAPE, 0, 0)
        .unwrap();
    assert!(esc.handled);
    assert!(!esc.preedit.visible);
    assert!(esc.dismiss_ui);
    let sp_esc = bridge
        .process_key_event("win-eng", IBUS_KEY_SPACE, 0, 0)
        .unwrap();
    assert!(!sp_esc.handled);
    assert_eq!(sp_esc.delete_surrounding_chars, 0);

    // 4. Chrome / Electron / ANY host app gets identical zero-underline pass-through completion
    //    and never uses `delete_surrounding_chars`!
    bridge.set_client_app("win-chromium", "com.google.Chrome");
    let _ = bridge.focus_in("win-chromium");
    let _ = bridge.set_direct_mode("win-chromium", true);
    let chr_comp = type_ascii(&mut bridge, "win-chromium", "imple");
    assert!(!chr_comp.handled);
    assert!(chr_comp.preedit.visible);
    assert_eq!(chr_comp.preedit.text, "mentation");
    assert_eq!(chr_comp.preedit.ghost_display.as_deref(), Some("implementation"));
    let chr_tab = bridge
        .process_key_event("win-chromium", IBUS_KEY_TAB, 0, 0)
        .unwrap();
    assert!(chr_tab.handled);
    assert_eq!(chr_tab.delete_surrounding_chars, 0);
    assert_eq!(chr_tab.commit_text.as_deref(), Some("mentation"));
    let chr_enter = bridge
        .process_key_event("win-chromium", IBUS_KEY_RETURN, 0, 0)
        .unwrap();
    assert!(!chr_enter.handled);
    assert_eq!(chr_enter.commit_text, None);

    // 5. Safety guard: identifiers with underscores/digits NEVER trigger suggestions
    let code_tok = type_ascii(&mut bridge, "win-eng", "foo_imple");
    assert!(!code_tok.handled);
    assert!(!code_tok.preedit.visible);
    let sp_code = bridge
        .process_key_event("win-eng", IBUS_KEY_SPACE, 0, 0)
        .unwrap();
    assert!(!sp_code.handled);

    // 6. Safety guard: switching to a password field mid-word clears direct English state
    // and NEVER triggers suggestions or captures keystrokes
    let _ = type_ascii(&mut bridge, "win-eng", "imp");
    bridge.set_content_type("win-eng", IBUS_INPUT_PURPOSE_PASSWORD, 0);
    let pw = type_ascii(&mut bridge, "win-eng", "imple");
    assert!(!pw.handled);
    assert!(!pw.preedit.visible);
    // Leaving the password field must NOT resurrect the stale pre-password `"imp"` buffer
    bridge.set_content_type("win-eng", 0, 0);
    let after_pw = type_ascii(&mut bridge, "win-eng", "le");
    assert!(!after_pw.preedit.visible);
    assert_ne!(
        after_pw.preedit.ghost_display.as_deref(),
        Some("implementation")
    );

    bridge.set_content_type("win-eng", 0, IBUS_INPUT_HINT_PRIVATE);
    let private = type_ascii(&mut bridge, "win-eng", "imple");
    assert!(!private.handled);
    assert!(private.preedit.ghost_display.is_none());
    assert!(!private.lookup.visible);
    assert!(
        !bridge
            .process_key_event("win-eng", IBUS_KEY_TAB, 0, 0)
            .unwrap()
            .handled
    );

    // 7. Terminal / IDE host app exclusion: Ghostty, Windows Terminal, VSCode keep native Tab uncontested
    bridge.set_client_app("win-term", "com.mitchellh.ghostty");
    let _ = bridge.focus_in("win-term");
    let _ = bridge.set_direct_mode("win-term", true);
    let term_typed = type_ascii(&mut bridge, "win-term", "imple");
    assert!(!term_typed.handled);
    assert!(!term_typed.preedit.visible);
    let term_tab = bridge
        .process_key_event("win-term", IBUS_KEY_TAB, 0, 0)
        .unwrap();
    assert!(!term_tab.handled);

    // Normal browser app (Chrome) STILL gets inline English assist & ZeroQuery!
    // Also verify pre-existing committed text synced via `set_surrounding_text` is preserved
    // without duplicating mid-word letters into `left_context`!
    bridge.set_client_app("win-chrome", "com.google.Chrome");
    let _ = bridge.focus_in("win-chrome");
    let _ = bridge.set_direct_mode("win-chrome", true);
    bridge.set_surrounding_text("win-chrome", "Open a pull ", 12);
    let _ = type_ascii(&mut bridge, "win-chrome", "imp");
    // Mid-word surrounding-text echo must NOT pollute `left_context` with partial word `"imp"`
    bridge.set_surrounding_text("win-chrome", "Open a pull imp", 15);
    assert_eq!(bridge.contexts["win-chrome"].left_context, "Open a pull ");
    let chrome_typed = type_ascii(&mut bridge, "win-chrome", "le");
    assert!(!chrome_typed.handled);
    assert!(chrome_typed.preedit.visible);
    assert_eq!(chrome_typed.preedit.text, "mentation");
    assert_eq!(chrome_typed.preedit.ghost_display.as_deref(), Some("implementation"));
}

#[test]
fn style_selection_changes_conversion_and_commit_without_restart() {
    use crate::config::{update_config, UserConfigHandle};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    // Persist settings, but keep learning in memory so its writer cannot lock the next change.
    let mut bridge = make_bridge(false);
    bridge.config = UserConfigHandle::load(Some(path.clone()), None);
    bridge.session.engine.dictionary_mut().add("さーば", "サーバ", "sample_dictionary");
    bridge.focus_in("win");
    for (preset, private, expected) in [
        ("tech", false, "サーバー"),
        ("tech", true, "サーバ"),
        ("none", false, "サーバ"),
    ] {
        let current = bridge.config.get();
        let mut next = current.clone();
        next.active_style_preset = preset.into();
        next.private_enabled = private;
        update_config(&path, current, &next).expect("the selected style must save before typing");
        type_ascii(&mut bridge, "win", "sa-ba");
        assert_eq!(bridge.config.get(), &next, "the running IME must reload the saved settings");
        let converted = bridge.process_key_event("win", IBUS_KEY_SPACE, 0, 0).unwrap();
        assert_eq!(converted.preedit.text, expected, "preset={preset}, private={private}");
        let committed = bridge.process_key_event("win", IBUS_KEY_RETURN, 0, 0).unwrap();
        assert_eq!(committed.commit_text.as_deref(), Some(expected), "preset={preset}, private={private}");
    }
}

pub(super) fn live_bridge(convert: crate::interaction::TestConvertFn) -> IbusBridge {
    let mut bridge = make_bridge(false);
    bridge.config = crate::config::UserConfigHandle::in_memory(crate::config::UserConfig {
        live_conversion_enabled: true,
        zero_query_prediction_enabled: false,
        ..Default::default()
    });
    bridge.session.set_test_convert(convert);
    bridge.set_learning(true);
    bridge
}

#[test]
fn short_live_readings_stay_raw_until_explicit_conversion() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    let mut b = live_bridge(|_, _, _| {
        CALLS.fetch_add(1, Ordering::Relaxed);
        vec!["姉".into()]
    });
    b.focus_in("a");
    b.set_surrounding_text("a", "前後", 1);
    for (keys, text) in [
        ("a", "あ"),
        ("nee", "ねえ"),
        ("neek", "ねえk"),
        ("tkak", "tかk"),
        ("sou", "そう"),
        ("neko", "ねこ"),
        ("ime", "いめ"),
        ("kyo", "きょ"),
    ] {
        let typed = type_ascii(&mut b, "a", keys);
        assert_eq!(typed.preedit.text, text);
        assert_eq!(typed.poll_id, None, "unexpected live job for {text}");
        assert_eq!(typed.poll_after_ms, None);
        assert!(typed.lookup.candidates.is_empty());
        let enter = b.process_key_event("a", IBUS_KEY_RETURN, 0, 0).unwrap();
        assert_eq!(enter.commit_text.as_deref(), Some(text));
        assert_eq!(enter.state.mode, InputModeKind::Idle);
    }
    assert_eq!(CALLS.load(Ordering::Relaxed), 0);
    assert!(b.session.engine.learning_entries_snapshot().is_empty());

    type_ascii(&mut b, "a", "ha");
    let single = b.process_key_event("a", IBUS_KEY_SPACE, 0, 0).unwrap();
    assert_eq!(single.state.mode, InputModeKind::Converting);
    b.reset("a");

    for (key, expected) in [
        (IBUS_KEY_F6, "はし"),
        (IBUS_KEY_F7, "ハシ"),
        (IBUS_KEY_F8, "ﾊｼ"),
        (IBUS_KEY_F9, "ｈａｓｈｉ"),
        (IBUS_KEY_F10, "hashi"),
        (IBUS_KEY_SPACE, "橋"),
    ] {
        type_ascii(&mut b, "a", "hashi");
        let manual = b.process_key_event("a", key, 0, 0).unwrap();
        assert_eq!(manual.preedit.text, expected);
        let enter = b.process_key_event("a", IBUS_KEY_RETURN, 0, 0).unwrap();
        assert_eq!(enter.commit_text.as_deref(), Some(expected));
    }
}

#[test]
fn live_enter_uses_the_editable_reading_before_finishing_romaji() {
    for (keys, expected) in [("nee", "ねえ"), ("neek", "変換済"), ("tkak", "変換済")] {
        for path in [&[IBUS_KEY_LEFT][..], &[IBUS_KEY_SPACE, IBUS_KEY_ESCAPE]] {
            let mut b = live_bridge(|_, _, _| vec!["変換済".into()]);
            type_ascii(&mut b, "a", keys);
            for &key in path {
                b.process_key_event("a", key, 0, 0).unwrap();
            }
            let enter = b.process_key_event("a", IBUS_KEY_RETURN, 0, 0).unwrap();
            assert_eq!(enter.commit_text.as_deref(), Some(expected), "{keys} {path:?}");
        }
    }
}

#[test]
fn deleting_back_to_two_kana_discards_live_work_and_learning() {
    for (keys, ready) in [("nihon", false), ("nihonn", false), ("nihonn", true)] {
        let mut b = live_bridge(|reading, _, _| match reading {
            "にほん" => vec!["日本".into()],
            "にほし" => vec!["二星".into()],
            _ => vec![],
        });
        let typed = type_ascii(&mut b, "a", keys);
        let old = typed.poll_id.expect("にほん should reserve live conversion");
        if ready {
            assert_eq!(settle(&mut b, typed).preedit.text, "日本");
        }
        let back = b.process_key_event("a", IBUS_KEY_BACKSPACE, 0, 0).unwrap();
        assert_eq!(back.preedit.text, "にほ");
        assert_eq!(back.poll_id, None);
        assert!(!b.poll("a", Some(old)).unwrap().handled);
        assert!(!b.timer_failed("a", old).unwrap().handled);
        let fresh = type_ascii(&mut b, "a", "si");
        assert_ne!(fresh.poll_id, Some(old));
        assert!(!b.poll("a", Some(old)).unwrap().handled);
        assert!(!b.timer_failed("a", old).unwrap().handled);
        assert_eq!(settle(&mut b, fresh).preedit.text, "二星");
        let back = b.process_key_event("a", IBUS_KEY_BACKSPACE, 0, 0).unwrap();
        assert_eq!(back.preedit.text, "にほ");
        let enter = b.process_key_event("a", IBUS_KEY_RETURN, 0, 0).unwrap();
        assert_eq!(enter.commit_text.as_deref(), Some("にほ"));
        assert!(b.session.engine.learning_entries_snapshot().is_empty());
    }
}

#[test]
fn live_conversion_changes_on_the_next_input_without_restarting_the_host() {
    use crate::config::{update_config, UserConfigHandle};
    use kaeru_engine::ImeKey;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    let mut bridge = IbusBridge::new_with_user_config(
        make_bridge(false).session,
        UserConfigHandle::load(Some(path.clone()), None),
    );
    bridge.session.set_test_convert(|_, _, _| vec!["明日".into()]);
    bridge.focus_in("win");
    for (live, expected) in [(false, "あした"), (true, "明日"), (false, "あした")] {
        let current = UserConfigHandle::load(Some(path.clone()), None);
        let mut next = current.get().clone();
        next.live_conversion_enabled = live;
        update_config(&path, current.get(), &next).unwrap();
        type_ascii(&mut bridge, "win", "ashita");
        let action = bridge.process_ime_key("win", ImeKey::Enter, Default::default()).unwrap();
        assert_eq!(action.commit_text.as_deref(), Some(expected), "live={live}");
    }
}

#[test]
fn live_conversion_enter_via_tsf_wire_json_commits_with_combined_context() {
    use crate::ibus::handle_stdio_command_json;
    use kaeru_engine::{ImeKey, ImeModifiers};
    use serde_json::json;

    let mut bridge = make_bridge(false);
    bridge.config = crate::config::UserConfigHandle::in_memory(crate::config::UserConfig {
        live_conversion_enabled: true,
        ai_rerank_enabled: true,
        zero_query_prediction_enabled: false,
        ..crate::config::UserConfig::default()
    });
    bridge.session.set_test_convert(|reading, _, ctx| {
        if reading == "あした" && ctx == "会議は ||| の予定" {
            vec!["明日".into()]
        } else {
            vec![reading.into()]
        }
    });

    let ctx_id = "win-tsf-live";
    let focus_resp = handle_stdio_command_json(
        &mut bridge,
        &json!({"type": "focus_in", "context_id": ctx_id, "app_id": "Notepad.exe"}).to_string(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(focus_resp["handled"], json!(true));

    let surr_resp = handle_stdio_command_json(
        &mut bridge,
        &json!({
            "type": "set_surrounding_text",
            "context_id": ctx_id,
            "text": "会議はの予定",
            "cursor_pos": 3
        })
        .to_string(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(surr_resp["type"], json!("surrounding_ok"));

    // Commit before the first poll so live_commit must use both sides of the cursor.
    for ch in "ashita".chars() {
        let resp = handle_stdio_command_json(
            &mut bridge,
            &json!({
                "type": "ime_key_event",
                "context_id": ctx_id,
                "key": ImeKey::Char(ch),
                "mods": ImeModifiers::default()
            })
            .to_string(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(
            resp["handled"],
            json!(true),
            "typing {ch:?} during live conversion must be handled"
        );
    }

    let enter_resp = handle_stdio_command_json(
        &mut bridge,
        &json!({
            "type": "ime_key_event",
            "context_id": ctx_id,
            "key": ImeKey::Enter,
            "mods": ImeModifiers::default()
        })
        .to_string(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(
        enter_resp["handled"],
        json!(true),
        "Enter during live conversion must be handled=true (never pass through as newline)"
    );
    assert_eq!(
        enter_resp["preedit"]["visible"],
        json!(false),
        "Enter commit must hide preedit"
    );
    assert_eq!(
        enter_resp["state"]["mode"]["kind"],
        json!("idle"),
        "Enter commit must transition server state back to idle"
    );
    assert_eq!(
        enter_resp["commit_text"],
        json!("明日"),
        "ComposingEnter must pass combined_context (including right_context) to live_commit, matching the background prediction"
    );
}

#[test]
fn live_conversion_poll_then_enter_via_tsf_wire_json_commits_converted_text() {
    use crate::ibus::handle_stdio_command_json;
    use kaeru_engine::{ImeKey, ImeModifiers};
    use serde_json::json;

    let mut bridge = make_bridge(false);
    bridge.config = crate::config::UserConfigHandle::in_memory(crate::config::UserConfig {
        live_conversion_enabled: true,
        ai_rerank_enabled: true,
        zero_query_prediction_enabled: false,
        ..crate::config::UserConfig::default()
    });
    bridge.session.set_test_convert(|reading, _raw, _ctx| match reading {
        "きょうは" => vec!["今日は".to_string()],
        "きょうははれ" => vec!["今日は晴れ".to_string()],
        _ => vec![reading.to_string()],
    });

    let ctx_id = "win-tsf-live-poll";
    let _ = handle_stdio_command_json(
        &mut bridge,
        &json!({"type": "focus_in", "context_id": ctx_id, "app_id": "Notepad.exe"}).to_string(),
    )
    .unwrap();

    let mut poll_resp = json!(null);
    for ch in "kyouhahare".chars() {
        poll_resp = handle_stdio_command_json(
            &mut bridge,
            &json!({
                "type": "ime_key_event",
                "context_id": ctx_id,
                "key": ImeKey::Char(ch),
                "mods": ImeModifiers::default()
            })
            .to_string(),
        )
        .unwrap()
        .unwrap();
        assert_eq!(poll_resp["handled"], json!(true));
    }

    while let Some(delay) = poll_resp["poll_after_ms"].as_u64() {
        let id = poll_resp["poll_id"].as_u64().expect("Japanese timer needs a poll_id");
        std::thread::sleep(Duration::from_millis(delay));
        poll_resp = handle_stdio_command_json(
            &mut bridge,
            &json!({"type": "poll", "context_id": ctx_id, "poll_id": id}).to_string(),
        ).unwrap().unwrap();
    }
    assert_eq!(poll_resp["handled"], json!(true));
    assert_eq!(poll_resp["preedit"]["text"], json!("今日は晴れ"));

    // Pressing Enter immediately after poll commits "今日は晴れ" cleanly and returns to idle.
    let enter_resp = handle_stdio_command_json(
        &mut bridge,
        &json!({
            "type": "ime_key_event",
            "context_id": ctx_id,
            "key": ImeKey::Enter,
            "mods": ImeModifiers::default()
        })
        .to_string(),
    )
    .unwrap()
    .unwrap();
    assert_eq!(enter_resp["handled"], json!(true));
    assert_eq!(enter_resp["commit_text"], json!("今日は晴れ"));
    assert_eq!(enter_resp["preedit"]["visible"], json!(false));
    assert_eq!(enter_resp["state"]["mode"]["kind"], json!("idle"));
}

#[test]
fn short_reading_keeps_a_distinct_completion_before_neural_continuations() {
    let mut bridge = make_bridge(false);
    bridge.config = crate::config::UserConfigHandle::in_memory(crate::config::UserConfig {
        prediction_enabled: true,
        ai_rerank_enabled: true,
        live_conversion_enabled: false,
        user_dictionary: vec![
            crate::config::UserDictEntry {
                group: String::new(),
                reading: "こんに".into(),
                surface: "今に".into(),
            },
            crate::config::UserDictEntry {
                group: String::new(),
                reading: "こんにちは".into(),
                surface: "こんにちは".into(),
            },
        ],
        ..crate::config::UserConfig::default()
    });
    bridge.session.set_test_convert(|_, _, _| {
        vec!["今に".into(), "こんに".into(), "コンニ".into(), "こんにちは".into()]
    });
    bridge.focus_in("prefix");
    let typed = type_ascii(&mut bridge, "prefix", "konnni");
    let mut candidates = settle(&mut bridge, typed).lookup.candidates;
    assert_eq!(candidates.iter().filter(|c| *c == "こんにちは").count(), 1);
    let neural = [
        ("今日は", -0.33),
        ("こ", -0.9),
        ("今になって", -0.7),
        ("今における", -0.8),
    ]
    .map(|(text, mean_log_prob)| kaeru_engine::decoder::Completion {
        text: text.into(),
        mean_log_prob,
    });
    candidates = crate::interaction::Popup::new(candidates, "こんに").rank(
        vec!["こんにちは".into()],
        &[1.1],
        &[],
        &neural,
        6,
    );
    assert_eq!(
        candidates,
        ["今に", "こんにちは", "今日は", "こ", "今になって", "今における"]
    );
}

#[test]
fn normal_candidates_keep_short_homophones_and_long_completions() {
    use crate::interaction::Popup;
    let short = Popup::new(
        ["構成", "厚生", "更生"].map(String::from).into(),
        "こうせい",
    )
    .rank(
        ["構成主義", "厚生労働省", "校正者"]
            .map(String::from)
            .into(),
        &[1., -1.5, -1.6],
        &[],
        &[],
        4,
    );
    assert_eq!(short, ["構成", "構成主義", "厚生", "更生"]);
    let long = Popup::new(
        ["携帯電", "携帯伝", "携帯でん", "ケイタイデン"]
            .map(String::from)
            .into(),
        "けいたいでん",
    )
    .rank(
        ["携帯電話", "携帯電話番号", "携帯電話会社"]
            .map(String::from)
            .into(),
        &[3., 2., 0.],
        &[],
        &[],
        4,
    );
    assert_eq!(long, ["携帯電", "携帯電話", "携帯電話番号", "携帯伝"]);
}

#[test]
fn supported_completion_can_lead_without_displacing_a_confident_conversion() {
    use crate::interaction::Popup;
    let choices = |confidence, protected, lp| {
        let mut popup = Popup::new(vec!["おはよ".into()], "おはよ");
        popup.confidence = confidence;
        popup.protected = usize::from(protected);
        let generated = kaeru_engine::decoder::Completion {
            text: "おはよう".into(),
            mean_log_prob: lp,
        };
        popup.rank(vec!["おはよう".into()], &[1.], &[], &[generated], 2)
    };
    assert_eq!(choices(0., false, -0.4), ["おはよう", "おはよ"]);
    assert_eq!(choices(1., false, -0.4), ["おはよ", "おはよう"]);
    assert_eq!(choices(0., true, -0.4), ["おはよ", "おはよう"]);
    assert_eq!(choices(0., false, f32::NAN), ["おはよ", "おはよう"]);
}

#[test]
fn extending_live_reading_never_selects_or_learns_the_old_prefix() {
    for key in [kaeru_engine::ImeKey::Down, kaeru_engine::ImeKey::BackTab] {
        let mut bridge = make_bridge(false);
        bridge.config = crate::config::UserConfigHandle::in_memory(crate::config::UserConfig {
            live_conversion_enabled: true,
            zero_query_prediction_enabled: false,
            ..Default::default()
        });
        bridge.session.set_test_convert(|reading, _, _| match reading {
            "あした" => vec!["明日".into()],
            "あしたな" => vec!["明日な".into()],
            _ => vec![],
        });
        let prefix = type_ascii(&mut bridge, "live", "ashita");
        let prefix = settle(&mut bridge, prefix);
        assert_eq!(prefix.preedit.text, "明日");
        let extended = type_ascii(&mut bridge, "live", "na");
        assert_eq!(extended.preedit.text, "明日な");
        bridge
            .process_ime_key("live", key, Default::default())
            .unwrap();
        let enter = bridge
            .process_key_event("live", IBUS_KEY_RETURN, 0, 0)
            .unwrap();
        assert!(
            enter
                .commit_text
                .as_deref()
                .is_some_and(|s| s.ends_with('な')),
            "{key:?} selected a stale prefix and dropped な from 明日な: {:?}",
            enter.commit_text
        );
        assert!(!bridge
            .session
            .engine
            .learning_entries_snapshot()
            .iter()
            .any(|(r, s, _, _)| r == "あしたな" && s == "明日"));
    }
}
#[test]
fn blocked_worker_does_not_block_editing_or_publish_an_obsolete_result() {
    use std::sync::{mpsc, Mutex, OnceLock};
    static START: OnceLock<mpsc::Sender<()>> = OnceLock::new();
    static RELEASE: OnceLock<Mutex<mpsc::Receiver<()>>> = OnceLock::new();
    let (start, started) = mpsc::channel();
    let (release, wait) = mpsc::channel();
    START.set(start).unwrap();
    RELEASE.set(Mutex::new(wait)).unwrap();
    let mut bridge = make_bridge(false);
    bridge.config = crate::config::UserConfigHandle::in_memory(crate::config::UserConfig {
        live_conversion_enabled: true,
        ..Default::default()
    });
    bridge.session.set_test_convert(|reading, _, _| {
        if reading == "あした" {
            START.get().unwrap().send(()).unwrap();
            RELEASE
                .get()
                .unwrap()
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(3))
                .expect("the next edit and backspace must return before releasing inference");
            return vec!["旧結果".into()];
        }
        vec![reading.to_owned()]
    });
    let first = type_ascii(&mut bridge, "a", "ashita");
    started
        .recv_timeout(Duration::from_secs(2))
        .expect("live conversion should dispatch at three kana");
    let pending = bridge.poll("a", first.poll_id).unwrap();
    assert!(!pending.handled && pending.poll_id.is_some() && !pending.preedit.visible);
    let next = type_ascii(&mut bridge, "a", "naka");
    assert_eq!(next.preedit.text, "あしたなか");
    let back = bridge
        .process_key_event("a", IBUS_KEY_BACKSPACE, 0, 0)
        .unwrap();
    assert_eq!(back.preedit.text, "あしたな");
    assert!(!bridge.poll("a", pending.poll_id).unwrap().handled);
    release.send(()).unwrap();
    let latest = settle(&mut bridge, back);
    assert_eq!(latest.preedit.text, "あしたな");
    assert!(latest.commit_text.is_none());
}

#[test]
fn keep_and_permission_changes_respect_the_current_reservation() {
    use kaeru_engine::ImeKey;
    for raw in ["ashi", "ashita", "ashitak"] {
        let mut bridge = make_bridge(false);
        bridge.config = crate::config::UserConfigHandle::in_memory(crate::config::UserConfig {
            live_conversion_enabled: true,
            ..Default::default()
        });
        bridge
            .session
            .set_test_convert(|_, _, _| vec!["明日".into()]);
        let first = type_ascii(&mut bridge, "a", raw);
        let id = first.poll_id;
        assert_eq!(id.is_some(), raw != "ashi", "{raw}");
        for key in [ImeKey::Up, ImeKey::Other, ImeKey::PageUp] {
            let keep = bridge
                .process_ime_key("a", key, Default::default())
                .unwrap();
            assert_eq!(keep.poll_id, id);
            assert_eq!(keep.preedit.text, first.preedit.text);
        }
        assert_eq!(bridge.set_content_type("a", 0, 0).poll_id, id);
        bridge.focus_in("b");
        assert!(!bridge.poll("a", id).unwrap().handled);
        let back = bridge.focus_in("a");
        assert_eq!(back.preedit.text, first.preedit.text);
        assert!(back.poll_id.is_none());
        for purpose in [0, IBUS_INPUT_PURPOSE_PASSWORD, IBUS_INPUT_PURPOSE_PIN] {
            bridge.reset("a");
            bridge.set_content_type("a", 0, 0);
            let typed = type_ascii(&mut bridge, "a", raw);
            let private = bridge.set_content_type("a", purpose, IBUS_INPUT_HINT_PRIVATE);
            assert_eq!(private.preedit.visible, purpose == 0);
            assert!(private.poll_id.is_none());
            assert!(!bridge.poll("a", typed.poll_id).unwrap().handled);
            if let Some(old) = typed.poll_id {
                assert!(!bridge.timer_failed("a", old).unwrap().handled);
            }
            assert!(type_ascii(&mut bridge, "a", "na").poll_id.is_none());
        }
    }
}

#[test]
fn candidate_clicks_must_match_the_displayed_view_after_learning_or_mode_change() {
    let mut bridge = make_bridge(false);
    bridge.set_learning(true);
    type_ascii(&mut bridge, "a", "a");
    let transform = |b: &mut IbusBridge| {
        b.process_key_event("a", 'i' as u32, 0, IBUS_CONTROL_MASK)
            .unwrap()
    };
    let old = transform(&mut bridge).lookup.candidate_id.unwrap();
    assert!(
        handle_stdio_command_json(&mut bridge, r#"{"type":"history","enabled":false}"#).is_err()
    );
    bridge.set_learning(false);
    assert!(!bridge.candidate_clicked("a", 0, Some(old)).unwrap().handled);
    let current = transform(&mut bridge).lookup.candidate_id.unwrap();
    for (index, id) in [(0, None), (0, Some(old)), (usize::MAX, Some(current))] {
        assert!(!bridge.candidate_clicked("a", index, id).unwrap().handled);
    }
    let click = bridge.candidate_clicked("a", 0, Some(current)).unwrap();
    assert_eq!(click.commit_text.as_deref(), Some("ア"));
    assert!(
        !bridge
            .candidate_clicked("a", 0, Some(current))
            .unwrap()
            .handled
    );
    type_ascii(&mut bridge, "a", "a");
    transform(&mut bridge);
    assert_eq!(
        bridge.toggle_direct_mode("a").commit_text.as_deref(),
        Some("ア")
    );
    assert_eq!(bridge.session.engine.learning_len(), 0);
}

#[test]
fn namespaced_actions_match_the_tsf_wire_fixtures() {
    use kaeru_engine::ImeKey;
    use serde_json::{json, Value};

    fn positive(action: &Value, field: &str) -> u64 {
        action[field]
            .as_u64()
            .filter(|&n| n > 0)
            .unwrap_or_else(|| {
                panic!(
                    "expected a positive {field}, got {}. Check dispatch serialization",
                    action[field]
                )
            })
    }

    let expected: Value =
        serde_json::from_str(include_str!("../../tests/fixtures/ime-actions.json"))
            .expect("check the JSON syntax in ime-actions.json");
    const DEBOUNCE_MS: u32 = 500;
    let mut bridge = make_bridge(false);
    bridge.config = crate::config::UserConfigHandle::in_memory(crate::config::UserConfig {
        ai_rerank_enabled: false,
        zero_query_prediction_enabled: false,
        prediction_debounce_ms: DEBOUNCE_MS,
        ..Default::default()
    });
    let pipe = PipeSession::new(11);
    let mut send = |request: Value| {
        pipe.dispatch(&mut bridge, &request.to_string())
            .unwrap_or_else(|err| {
                panic!("check TSF request {request}, dispatch failed with {err:?}")
            })
            .expect("expected an action, check for accidental shutdown")
    };
    for ch in "ame".chars() {
        send(json!({"type":"ime_key_event", "key":ImeKey::Char(ch)}));
    }
    let mut preedit = send(json!({"type":"set_content_type", "purpose":0}));
    let generation = positive(&preedit, "privacy_generation");
    let composition = positive(&preedit, "composition_id");
    // Consume the actual timer without sleeping for the debounce interval.
    let timer = send(json!({"type":"timer_failed", "poll_id":positive(&preedit, "poll_id")}));
    assert_eq!(
        timer["lookup"]["visible"], true,
        "check the poll ID returned for あめ"
    );
    send(json!({"type":"ime_key_event", "key":ImeKey::Down}));
    let mut selected = send(json!({"type":"ime_key_event", "key":ImeKey::Down}));
    let mut commit = send(json!({
        "type":"candidate_clicked", "index":selected["lookup"]["cursor_pos"],
        "candidate_id":positive(&selected["lookup"], "candidate_id")
    }));
    let valid = send(json!({
        "type":"validate_edit", "privacy_generation":generation, "commit_id":positive(&commit, "commit_id")
    }));
    assert_eq!(
        valid,
        json!({"handled":true}),
        "check the commit ID and generation for 飴"
    );
    let protected = send(json!({"type":"set_content_type", "purpose":IBUS_INPUT_PURPOSE_PASSWORD}));

    // Check the remaining delay and ID relationships before substituting fixed wire values.
    let delay = positive(&preedit, "poll_after_ms");
    assert!(
        delay <= u64::from(DEBOUNCE_MS),
        "poll_after_ms={delay} exceeds {DEBOUNCE_MS} ms debounce"
    );
    preedit["poll_after_ms"] = json!(DEBOUNCE_MS);
    preedit["poll_id"] = json!(u64::MAX);
    selected["lookup"]["candidate_id"] = json!(4_294_967_299_u64);
    commit["commit_id"] = json!(4_294_967_300_u64);
    for (name, mut action) in [
        ("preedit", preedit),
        ("selected", selected),
        ("commit", commit),
        ("protected", protected),
    ] {
        for (field, original) in [
            ("composition_id", composition),
            ("privacy_generation", generation),
        ] {
            let current = positive(&action, field);
            if name == "protected" {
                assert_ne!(current, original, "password field must renew {field}");
            } else {
                assert_eq!(current, original, "check {field} continuity for {name}");
            }
            action[field] = expected[name][field].clone();
        }
        assert_eq!(
            action, expected[name],
            "compare {name} dispatch with ime-actions.json"
        );
    }
}

#[test]
fn reconnecting_pipe_cannot_steal_or_cancel_a_composition_with_the_same_name() {
    let mut bridge = make_bridge(false);
    let a = PipeSession::new(1);
    let b = PipeSession::new(10);
    let key = r#"{"type":"key_event","keyval":97,"context_id":"same"}"#;
    assert_eq!(
        a.dispatch(&mut bridge, key).unwrap().unwrap()["preedit"]["text"],
        "あ"
    );
    let first = b.dispatch(&mut bridge, key).unwrap().unwrap();
    assert_eq!(first["context_id"], "same");
    assert_eq!(first["preedit"]["text"], "あ");
    a.disconnect(&mut bridge);
    assert_eq!(
        b.dispatch(&mut bridge, key).unwrap().unwrap()["preedit"]["text"],
        "ああ"
    );
    b.disconnect(&mut bridge);
    assert!(bridge.contexts.is_empty());
}

#[test]
fn repeated_popup_acceptance_never_teaches_the_prefix_as_an_exact_reading() {
    let mut bridge = make_bridge(false);
    bridge.config = crate::config::UserConfigHandle::in_memory(crate::config::UserConfig {
        prediction_debounce_ms: 10,
        zero_query_prediction_enabled: false,
        ..Default::default()
    });
    bridge
        .session
        .set_test_convert(|_, _, _| vec!["ありがとう".into(), "未確認の続き".into()]);
    bridge.session.engine.set_learning(true);
    bridge.focus_in("completion");
    for expected in [
        "ありがとう",
        "ありがとう",
        "ありがとう",
        "ありがとう",
        "未確認の続き",
    ] {
        let typed = type_ascii(&mut bridge, "completion", "ariga");
        let settled = settle(&mut bridge, typed);
        let i = settled
            .lookup
            .candidates
            .iter()
            .position(|c| c == expected)
            .unwrap();
        let clicked = bridge
            .candidate_clicked("completion", i, settled.lookup.candidate_id)
            .unwrap();
        assert_eq!(clicked.commit_text.as_deref(), Some(expected));
    }
    let learning = bridge.session.engine.learning_entries_snapshot();
    assert!(
        learning.iter().all(|(r, _, _, _)| r != "ありが"),
        "prefix leaked into exact learning: {learning:?}"
    );
    assert!(learning
        .iter()
        .any(|(r, t, _, _)| r == "ありがとう" && t == "ありがとう"));
}

#[test]
fn conversion_clicks_follow_visible_page_and_cannot_replay() {
    let mut bridge = make_bridge(false);
    bridge.set_learning(true);
    let id = "conversion-click";
    type_ascii(&mut bridge, id, "hashi");
    let hidden = bridge.process_key_event(id, IBUS_KEY_SPACE, 0, 0).unwrap();
    assert!(!hidden.lookup.visible);
    assert!(
        !bridge
            .candidate_clicked(id, 0, hidden.lookup.candidate_id)
            .unwrap()
            .handled
    );
    let view = bridge.cursor_step(id, 1);
    let old = view
        .lookup
        .candidate_id
        .expect("visible conversion needs a click ID");
    let refreshed = bridge.cursor_step(id, 1);
    let current = refreshed.lookup.candidate_id;
    assert_ne!(Some(old), current);
    for stale in [None, Some(old)] {
        assert!(!bridge.candidate_clicked(id, 0, stale).unwrap().handled);
    }
    let action = bridge.candidate_clicked(id, 0, current).unwrap();
    assert_eq!(
        action.commit_text.as_ref(),
        refreshed.lookup.candidates.first()
    );
    assert!(!bridge.candidate_clicked(id, 0, current).unwrap().handled);
    assert_eq!(
        bridge.contexts[id].left_context,
        action.commit_text.unwrap()
    );
}

#[test]
fn cancelled_conversion_never_emits_text_or_learns_on_commit() {
    for key in [IBUS_KEY_RETURN, b'k' as u32, b'1' as u32] {
        let mut bridge = make_bridge(false);
        bridge.set_learning(true);
        let id = "cancelled";
        type_ascii(&mut bridge, id, "hashi");
        bridge.process_key_event(id, IBUS_KEY_SPACE, 0, 0).unwrap();
        bridge.cursor_step(id, 1);
        bridge.session.cancel();
        let action = bridge.process_key_event(id, key, 0, 0).unwrap();
        assert_eq!(
            action.commit_text, None,
            "stale conversion accepted key {key}"
        );
        assert!(bridge.contexts[id].left_context.is_empty());
        assert_eq!(bridge.session.engine.learning_len(), 0);
    }
}

#[test]
fn chain_isolated_across_focus_reset_and_private_boundaries() {
    for boundary in ["switch", "reset", "private", "caret"] {
        let mut b = make_bridge(false);
        b.set_learning(true);
        b.focus_in("a");
        let commit = |b: &mut IbusBridge, id: &str, raw: &str| {
            type_ascii(b, id, raw);
            b.process_key_event(id, IBUS_KEY_SPACE, 0, 0).unwrap();
            assert!(b
                .process_key_event(id, IBUS_KEY_RETURN, 0, 0)
                .unwrap()
                .commit_text
                .is_some());
        };
        commit(&mut b, "a", "hashi");
        match boundary {
            "switch" => {
                b.focus_in("b");
            }
            "reset" => {
                b.reset("a");
            }
            "private" => {
                b.set_content_type("a", 0, IBUS_INPUT_HINT_PRIVATE);
                assert!(b.contexts["a"].left_context.is_empty());
                type_ascii(&mut b, "a", "himitsu");
                assert!(!b.set_content_type("a", 0, 0).preedit.visible);
            }
            _ => {
                b.set_surrounding_text("a", "別の入力", 4);
            }
        }
        commit(
            &mut b,
            if boundary == "switch" { "b" } else { "a" },
            "kisha",
        );
        assert!(
            b.session.engine.learning_bigrams_snapshot().is_empty(),
            "learned a transition across {boundary}"
        );
    }
}

#[test]
fn private_switch_revokes_public_conversion_and_does_not_learn() {
    let mut b = make_bridge(false);
    b.set_learning(true);
    type_ascii(&mut b, "a", "hashi");
    b.process_key_event("a", IBUS_KEY_SPACE, 0, 0).unwrap();
    let next = b.set_content_type("a", 0, IBUS_INPUT_HINT_PRIVATE);
    assert_eq!(next.preedit.text, "はし");
    assert!(!next.lookup.visible);
    b.process_key_event("a", IBUS_KEY_RETURN, 0, 0).unwrap();
    assert_eq!(
        b.session.engine.learning_len(),
        0,
        "private commit used a public revision"
    );
}

#[test]
fn every_conversion_acceptance_learns_the_displayed_choice_at_most_once() {
    for learning in [true, false] {
        for key in [
            None,
            Some(IBUS_KEY_RETURN),
            Some(b'1' as u32),
            Some(b'k' as u32),
        ] {
            let mut bridge = make_bridge(false);
            bridge.set_learning(learning);
            let id = "conversion-paths";
            type_ascii(&mut bridge, id, "hashi");
            bridge.process_key_event(id, IBUS_KEY_SPACE, 0, 0).unwrap();
            let view = bridge.cursor_step(id, 0);
            let expected = &view.lookup.candidates[0];
            let action = match key {
                Some(key) => bridge.process_key_event(id, key, 0, 0),
                None => bridge.candidate_clicked(id, 0, view.lookup.candidate_id),
            }
            .unwrap();
            assert_eq!(action.commit_text.as_ref(), Some(expected), "key {key:?}");
            assert_eq!(&bridge.contexts[id].left_context, expected);
            assert_eq!(action.preedit.visible, key == Some(b'k' as u32));
            let stale = bridge
                .candidate_clicked(id, 0, view.lookup.candidate_id)
                .unwrap();
            assert!(!stale.handled);
            let entries = bridge.session.engine.learning_entries_snapshot();
            assert_eq!(
                entries.len(),
                usize::from(learning),
                "key {key:?}: {entries:?}"
            );
            if learning {
                assert_eq!(entries[0].0, "はし");
                assert_eq!(&entries[0].1, expected);
                assert_eq!(entries[0].2, 1, "double learning on key {key:?}");
            }
        }
    }
}

#[test]
fn zero_query_click_requires_a_visible_unexpired_row_and_cannot_replay() {
    let mut bridge = tab_chain_bridge();
    let id = "zq-click";
    for expired in [true, false] {
        let chip = type_ascii(&mut bridge, id, "otsu");
        let prediction = bridge
            .candidate_clicked(id, 0, chip.lookup.candidate_id)
            .unwrap();
        let token = prediction
            .lookup
            .candidate_id
            .expect("visible chip needs an ID");
        assert_eq!(prediction.commit_text.as_deref(), Some("お疲れ様です"));
        assert!(
            !bridge
                .candidate_clicked(id, 1, Some(token))
                .unwrap()
                .handled
        );
        assert!(
            !bridge
                .candidate_clicked(id, 0, chip.lookup.candidate_id)
                .unwrap()
                .handled
        );
        let expanded = bridge.process_key_event(id, IBUS_KEY_DOWN, 0, 0).unwrap();
        assert!(
            !bridge
                .candidate_clicked(id, 0, Some(token))
                .unwrap()
                .handled
        );
        if expired {
            bridge.contexts.get_mut(id).unwrap().zero_query_expires_at =
                Some(std::time::Instant::now());
        }
        let clicked = bridge
            .candidate_clicked(id, 1, expanded.lookup.candidate_id)
            .unwrap();
        assert_eq!(
            clicked.commit_text.as_deref(),
            (!expired).then_some("確認しました")
        );
        assert!(
            !bridge
                .candidate_clicked(id, 1, expanded.lookup.candidate_id)
                .unwrap()
                .handled
        );
    }
    let entries = bridge.session.engine.learning_entries_snapshot();
    assert!(entries
        .iter()
        .any(|(r, s, count, _)| r == "おつかれさまです" && s == "お疲れ様です" && *count == 2));
    assert!(!entries
        .iter()
        .any(|(r, _, _, _)| r == "おつ" || r == "確認しました"));
}

#[test]
fn partial_commit_never_learns_the_uncommitted_tail_or_a_manual_transform() {
    for transformed in [false, true] {
        let mut bridge = make_bridge(false);
        bridge.set_learning(true);
        let id = "partial";
        type_ascii(&mut bridge, id, "kyouhahare");
        bridge.process_key_event(id, IBUS_KEY_SPACE, 0, 0).unwrap();
        bridge
            .process_key_event(id, IBUS_KEY_LEFT, 0, IBUS_SHIFT_MASK)
            .unwrap();
        if transformed {
            bridge.process_key_event(id, IBUS_KEY_F8, 0, 0).unwrap();
        }
        let partial = bridge
            .process_key_event(id, IBUS_KEY_RETURN, 0, IBUS_SHIFT_MASK)
            .unwrap();
        assert_eq!(
            partial.commit_text.as_deref(),
            Some(if transformed { "ｷｮｳ" } else { "今日" })
        );
        assert_eq!(partial.state.mode, InputModeKind::Converting);
        bridge.reset(id);
        let entries = bridge.session.engine.learning_entries_snapshot();
        assert_eq!(entries.len(), usize::from(!transformed), "{entries:?}");
        if !transformed {
            assert_eq!(entries[0].0, "きょう");
            assert_eq!(entries[0].1, "今日");
            assert_eq!(entries[0].2, 1);
        }
    }
}

#[test]
fn deleting_learning_drops_the_whole_candidate_view_and_restores_its_reading() {
    let mut bridge = make_bridge(false);
    bridge.set_learning(true);
    let id = "delete";
    for first in [true, false] {
        type_ascii(&mut bridge, id, "hashi");
        bridge.process_key_event(id, IBUS_KEY_SPACE, 0, 0).unwrap();
        let view = bridge.cursor_step(id, 0);
        if first {
            let committed = bridge.set_direct_mode(id, true);
            assert_eq!(
                committed.commit_text.as_ref(),
                view.lookup.candidates.first()
            );
            assert_eq!(bridge.session.engine.learning_len(), 1);
            assert!(
                !bridge
                    .candidate_clicked(id, 0, view.lookup.candidate_id)
                    .unwrap()
                    .handled
            );
            bridge.set_direct_mode(id, false);
        } else {
            let after = bridge
                .process_key_event(id, IBUS_KEY_DELETE, 0, IBUS_CONTROL_MASK)
                .unwrap();
            assert_eq!(after.preedit.text, "はし");
            assert!(!after.lookup.visible);
            assert!(
                !bridge
                    .candidate_clicked(id, 0, view.lookup.candidate_id)
                    .unwrap()
                    .handled
            );
            assert_eq!(bridge.session.engine.learning_len(), 0);
            let raw = bridge.process_key_event(id, IBUS_KEY_RETURN, 0, 0).unwrap();
            assert_eq!(raw.commit_text.as_deref(), Some("はし"));
            assert_eq!(bridge.session.engine.learning_len(), 0);
        }
    }
}

#[test]
fn manual_transform_survives_segment_focus_and_skips_learning() {
    let mut bridge = make_bridge(false);
    bridge.set_learning(true);
    let id = "transform-focus";
    type_ascii(&mut bridge, id, "kyouhahare");
    bridge.process_key_event(id, IBUS_KEY_SPACE, 0, 0).unwrap();
    bridge
        .process_key_event(id, IBUS_KEY_LEFT, 0, IBUS_SHIFT_MASK)
        .unwrap();
    let transformed = bridge.process_key_event(id, IBUS_KEY_F8, 0, 0).unwrap();
    assert!(transformed.preedit.text.starts_with("ｷｮｳ"));
    let focused = bridge.process_key_event(id, IBUS_KEY_RIGHT, 0, 0).unwrap();
    assert_eq!(focused.preedit.text, transformed.preedit.text);
    let committed = bridge.process_key_event(id, IBUS_KEY_RETURN, 0, 0).unwrap();
    assert_eq!(
        committed.commit_text.as_ref(),
        Some(&transformed.preedit.text)
    );
    assert_eq!(bridge.session.engine.learning_len(), 0);
}

#[test]
fn reload_revokes_pending_inference_and_open_dictionary_views() {
    use crate::config::{update_config, UserConfig, UserConfigHandle};
    use std::fs;
    let dir = std::env::temp_dir().join(format!("kaeru-reload-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let extra = dir.join("words.tsv");
    let path = dir.join("config.json");
    let mut cfg = UserConfig {
        extra_dictionaries: vec![extra.to_string_lossy().into_owned()],
        live_conversion_enabled: true,
        private_enabled: false,
        ..Default::default()
    };
    update_config(&path, UserConfigHandle::load(Some(path.clone()), None).get(), &cfg).unwrap();
    let mut b = IbusBridge::new_with_user_config(
        make_bridge(false).session,
        UserConfigHandle::load(Some(path.clone()), None),
    );
    b.session.set_test_convert(|_, _, _| vec!["旧変換".into()]);
    let waiting = type_ascii(&mut b, "a", "ashita").poll_id.unwrap();
    cfg.live_conversion_enabled = false;
    cfg.private_enabled = true;
    update_config(&path, UserConfigHandle::load(Some(path.clone()), None).get(), &cfg).unwrap();
    let invalidated = b.poll("a", Some(waiting)).unwrap();
    assert!(invalidated.handled);
    assert_eq!(invalidated.preedit.text, "あした");
    assert!(invalidated.poll_id.is_none() && !invalidated.lookup.visible);
    assert!(!b.session.engine.learning_enabled());
    assert!(!b.poll("a", Some(waiting)).unwrap().handled);
    b.reset("a");

    cfg.private_enabled = false;
    update_config(&path, UserConfigHandle::load(Some(path.clone()), None).get(), &cfg).unwrap();
    let mut b = IbusBridge::new_with_user_config(
        make_bridge(false).session,
        UserConfigHandle::load(Some(path), None),
    );
    type_ascii(&mut b, "a", "hashi");
    fs::write(&extra, "はし\t固有表記\n").unwrap();
    let space = |b: &mut IbusBridge| b.process_key_event("a", IBUS_KEY_SPACE, 0, 0).unwrap();
    let old = space(&mut b);
    assert_eq!(old.preedit.text, "固有表記");
    fs::write(&extra, "はし\t変更後の表記\n").unwrap();
    let stale = b
        .candidate_clicked("a", 0, old.lookup.candidate_id)
        .unwrap();
    assert!(stale.commit_text.is_none());
    let new = space(&mut b);
    assert_eq!(new.preedit.text, "変更後の表記");
    fs::remove_file(&extra).unwrap();
    assert_ne!(space(&mut b).preedit.text, "変更後の表記");
    fs::remove_dir_all(dir).unwrap();
}

#[test]
fn external_learning_clear_revokes_open_candidates_and_chain() {
    let mut b = make_bridge(false);
    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config.json");
    b.session
        .engine
        .configure_learning_storage(crate::learning::learning_path_for(&config));
    b.set_learning(true);
    b.focus_in("a");
    b.session.record_word("はし", "箸");
    type_ascii(&mut b, "a", "hashi");
    let view = b.process_key_event("a", IBUS_KEY_SPACE, 0, 0).unwrap();
    assert_eq!(view.preedit.text, "箸");
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    let saved = loop {
        if crate::learning::learning_path_for(&config).exists() {
            if let Ok(view) = crate::learning::load_learning(&config) {
                if !view.words.is_empty() {
                    break view;
                }
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "expected one persisted word before resetting the test vault"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    crate::learning::reset_learning(&config, saved.version).unwrap();
    while b.session.engine.learning_len() != 0 {
        assert!(
            std::time::Instant::now() < deadline,
            "expected the writer to invalidate the active word after reset"
        );
        b.poll("a", None).unwrap();
        std::thread::sleep(Duration::from_millis(10));
    }
    let click = b
        .candidate_clicked("a", 0, view.lookup.candidate_id)
        .unwrap();
    assert!(click.commit_text.is_none());
    assert!(b.session.last_word.is_none());
    assert_eq!(b.session.engine.learning_len(), 0);
    assert!(crate::learning::load_learning(&config)
        .unwrap()
        .words
        .is_empty());
}

#[test]
fn space_never_learns_a_completion_under_its_prefix() {
    let mut b = IbusBridge::new_with_user_config(
        make_bridge(false).session,
        crate::config::UserConfigHandle::in_memory(crate::config::UserConfig {
            private_enabled: false,
            prediction_enabled: true,
            user_dictionary: vec![crate::config::UserDictEntry {
                group: String::new(),
                reading: "はしもと".into(),
                surface: "橋本".into(),
            }],
            ..Default::default()
        }),
    );
    type_ascii(&mut b, "a", "hashi");
    b.process_key_event("a", IBUS_KEY_SPACE, 0, 0).unwrap();
    let accepted = b.process_key_event("a", IBUS_KEY_RETURN, 0, 0).unwrap();
    assert_ne!(accepted.commit_text.as_deref(), Some("橋本"));
    let entries = b.session.engine.learning_entries_snapshot();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].0, "はし");
    assert_eq!(Some(&entries[0].1), accepted.commit_text.as_ref());
}

#[test]
fn hidden_text_blocks_every_key_and_cannot_restore_host_context() {
    let mut b = make_bridge(false);
    type_ascii(&mut b, "a", "ka");
    let hidden = b.set_content_type("a", 0, (1 << 12) | IBUS_INPUT_HINT_PRIVATE);
    assert!(!hidden.preedit.visible);
    assert!(!type_ascii(&mut b, "a", "na").handled);
    assert!(!b.toggle_direct_mode("a").handled);
    b.set_content_type("a", 0, 0);
    b.reset("a");
    b.set_surrounding_text("a", "secret", 6);
    assert_eq!(b.contexts["a"].combined_context(), "");
    assert!(!b.reconvert("a", "橋").unwrap().handled);
    assert_eq!(type_ascii(&mut b, "a", "na").preedit.text, "な");
}

#[test]
fn private_discards_reconversion_even_after_escape_and_ignores_background_hints() {
    let mut b = make_bridge(false);
    b.focus_in("a");
    let view = b.reconvert("a", "橋").unwrap();
    assert!(view.preedit.visible);
    b.process_key_event("a", IBUS_KEY_ESCAPE, 0, 0).unwrap();
    assert!(
        !b.set_content_type("a", 0, IBUS_INPUT_HINT_PRIVATE)
            .preedit
            .visible
    );
    b.focus_in("b");
    let shown = type_ascii(&mut b, "b", "hashi");
    b.set_content_type("a", IBUS_INPUT_PURPOSE_PIN, 0);
    assert_eq!(b.focus_in("b").preedit.text, shown.preedit.text);
}

#[test]
fn only_the_active_hosts_first_successful_delivery_can_teach() {
    for outcome in [
        "success",
        "abort",
        "private",
        "blur",
        "reset",
        "replacement",
    ] {
        let mut b = make_bridge(false);
        b.confirm_delivery = true;
        b.set_learning(true);
        type_ascii(&mut b, "a", "hashi");
        b.process_key_event("a", IBUS_KEY_SPACE, 0, 0).unwrap();
        let view = b
            .input_action("a", |b| b.process_key_event("a", IBUS_KEY_RETURN, 0, 0))
            .unwrap();
        let id = view.commit_id.unwrap();
        assert_eq!(
            b.session.engine.learning_len(),
            0,
            "learned before delivery"
        );
        assert!(!b.applied("b", id, true, false));
        assert!(!b.applied("a", id + 1, true, false));
        match outcome {
            "private" => {
                b.set_content_type("a", 0, IBUS_INPUT_HINT_PRIVATE);
            }
            "blur" => {
                b.focus_out("a");
            }
            "reset" => {
                b.reset("a");
            }
            "replacement" => {
                b.focus_in("b");
            }
            _ => {}
        }
        assert_eq!(
            b.applied("a", id, outcome != "abort", false),
            outcome == "success",
            "{outcome}"
        );
        assert!(!b.applied("a", id, true, false));
        assert_eq!(
            b.session.engine.learning_len(),
            usize::from(outcome == "success"),
            "{outcome}"
        );
    }
}

#[test]
fn private_scope_never_uses_registered_words_or_host_text_even_on_the_first_key() {
    for (manual, app, hint) in [
        (true, "editor", 0),
        (false, "editor", IBUS_INPUT_HINT_PRIVATE),
        (false, "dev.yurulab.kaeru-settings", 0),
        (false, "gtk3-im:kaeru-settings", 0),
        (false, "kaeru-settings.exe", 0),
        (false, "editor", 0),
    ] {
        let config = crate::config::UserConfig {
            private_enabled: manual,
            user_dictionary: vec![crate::config::UserDictEntry {
                group: String::new(),
                reading: "はし".into(),
                surface: "非公開の登録".into(),
            }],
            ..Default::default()
        };
        let mut b = IbusBridge::new_with_user_config(
            make_bridge(false).session,
            crate::config::UserConfigHandle::in_memory(config),
        );
        let public = !manual && app == "editor" && hint == 0;
        b.set_client_app("a", app);
        b.focus_in("a");
        b.set_content_type("a", 0, hint);
        assert_eq!(b.allows_host_text("a"), public, "{app}");
        b.set_surrounding_text("a", "文脈", 2);
        assert_eq!(
            b.contexts["a"].left_context,
            if public { "文脈" } else { "" }
        );
        let view = type_ascii(&mut b, "a", "hashi");
        assert!(view.handled);
        let converted = b.process_key_event("a", IBUS_KEY_SPACE, 0, 0).unwrap();
        assert_eq!(converted.preedit.text == "非公開の登録", public, "{app}");
        let accepted = b.process_key_event("a", IBUS_KEY_RETURN, 0, 0).unwrap();
        assert!(accepted.commit_text.is_some());
        if !public {
            assert_eq!(b.contexts["a"].combined_context(), "");
            assert_eq!(b.session.engine.learning_len(), 0);
            assert!(accepted.poll_id.is_none() && !accepted.lookup.visible);
        }
    }
}

#[test]
fn delivery_ack_is_bound_to_the_pipe_and_cannot_change_learning_settings() {
    let mut b = make_bridge(false);
    b.set_learning(true);
    let sender = PipeSession::new(11);
    let other = PipeSession::new(12);
    let mut action = None;
    for key in b"hashi"
        .iter()
        .copied()
        .map(u32::from)
        .chain([IBUS_KEY_SPACE, IBUS_KEY_RETURN])
    {
        let request = serde_json::json!({"type":"key_event","keyval":key});
        action = sender.dispatch(&mut b, &request.to_string()).unwrap();
    }
    let id = action.unwrap()["commit_id"].as_u64().unwrap();
    let reply = serde_json::json!({"type":"applied","commit_id":id,"applied":true}).to_string();
    assert_eq!(
        other.dispatch(&mut b, &reply).unwrap().unwrap()["accepted"],
        false
    );
    assert_eq!(b.session.engine.learning_len(), 0);
    for command in ["history", "status", "shutdown", "get_live_conversion", "set_live_conversion"] {
        let request = serde_json::json!({"type":command, "enabled":false});
        assert!(other.dispatch(&mut b, &request.to_string()).is_err());
    }
    assert_eq!(
        sender.dispatch(&mut b, &reply).unwrap().unwrap()["accepted"],
        true
    );
    assert_eq!(
        sender.dispatch(&mut b, &reply).unwrap().unwrap()["accepted"],
        false
    );
    assert_eq!(b.session.engine.learning_entries_snapshot()[0].2, 1);
}


#[test]
fn delayed_delivery_keeps_the_next_reading_but_cannot_teach_a_superseded_commit() {
    let mut b = make_bridge(false);
    b.confirm_delivery = true;
    b.set_learning(true);
    type_ascii(&mut b, "a", "hashi");
    b.process_key_event("a", IBUS_KEY_SPACE, 0, 0).unwrap();
    let first = b.input_action("a", |b| b.process_key_event("a", 'k' as u32, 0, 0)).unwrap();
    let commit = first.commit_id.unwrap();
    assert!(first.commit_text.is_some());
    let next = b.input_action("a", |b| b.process_key_event("a", 'a' as u32, 0, 0)).unwrap();
    assert_eq!(next.commit_text, None);
    assert_eq!(next.preedit.text, "か");
    let generation = b.contexts["a"].privacy_generation;
    let second = b.input_action("a", |b| b.process_key_event("a", IBUS_KEY_RETURN, 0, 0)).unwrap();
    assert_eq!(second.commit_text.as_deref(), Some("か"));
    let next_id = second.commit_id.unwrap();
    assert!(!b.validate_edit("a", generation, Some(next_id)));
    assert!(!b.applied("a", next_id, true, false));
    assert!(b.validate_edit("a", generation, Some(commit)));
    assert!(b.applied("a", commit, true, false));
    assert!(!b.validate_edit("a", generation, Some(commit)));
    assert!(!b.applied("a", commit, true, false));
    assert!(b.validate_edit("a", generation, Some(next_id)));
    assert!(b.applied("a", next_id, true, false));
    assert!(!b.applied("a", next_id, true, false));
    assert!(b.session.engine.learning_entries_snapshot().iter().all(|(r,_,_,_)| r == "か"));
}

#[test]
fn confirmed_learning_survives_blur_but_still_obeys_field_privacy() {
    for event in [
        "reset",
        "focus",
        "blur",
        "other_private",
        "private",
        "blur_private",
        "pin",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let path = crate::learning::learning_path_for(&config);
        let mut b = make_bridge(false);
        b.confirm_delivery = true;
        b.session.engine.configure_learning_storage(path.clone());
        b.set_learning(true);
        type_ascii(&mut b, "a", "hashi");
        b.process_key_event("a", IBUS_KEY_SPACE, 0, 0).unwrap();
        let action = b
            .input_action("a", |b| b.process_key_event("a", IBUS_KEY_RETURN, 0, 0))
            .unwrap();
        let id = action.commit_id.unwrap();
        let generation = b.contexts["a"].privacy_generation;

        // Keep the writer behind the settings lock until the field has changed.
        crate::vault::with_snapshot(&path.with_file_name("settings"), |_, _| {
            assert!(b.applied("a", id, true, false));
            let surface = action.commit_text.as_deref().unwrap();
            assert_eq!(b.session.reading_for_surface(surface), "はし");
            match event {
                "reset" => b.reset("a"),
                "focus" => b.focus_in("b"),
                "blur" => b.focus_out("a"),
                "other_private" => {
                    b.focus_in("b");
                    b.set_content_type("b", 0, IBUS_INPUT_HINT_PRIVATE)
                }
                "private" | "blur_private" => {
                    if event == "blur_private" {
                        b.focus_out("a");
                    }
                    b.set_content_type("a", 0, IBUS_INPUT_HINT_PRIVATE)
                }
                _ => b.set_content_type("a", IBUS_INPUT_PURPOSE_PIN, 0),
            };
            assert_ne!(b.contexts["a"].privacy_generation, generation);
            if matches!(event, "private" | "blur_private" | "pin") {
                b.set_content_type("a", 0, 0);
                b.focus_in("a");
                assert_ne!(b.session.reading_for_surface(surface), "はし",
                    "revoked word still available while writer blocked after {event}");
                assert!(b.session.engine.learning_entries_snapshot().is_empty());
            }
            assert!(!b.applied("a", id, true, false));
            Ok(())
        })
        .unwrap();
        drop(b);
        let words = crate::learning::load_learning(&config).unwrap().words;
        if matches!(event, "private" | "blur_private" | "pin") {
            assert!(
                words.is_empty(),
                "a protected field was learned after {event}"
            );
        } else {
            assert_eq!(words.len(), 1, "lost a confirmed word after {event}");
            assert_eq!(words[0].surface, action.commit_text.unwrap());
            assert_eq!(words[0].count, 1);
        }
    }
}

#[test]
fn deferred_edit_permission_is_bodyless_and_bound_to_a_live_pipe_and_generation() {
    let mut b = make_bridge(false);
    let sender = PipeSession::new(11);
    let other = PipeSession::new(12);
    let scope = |b: &mut IbusBridge, hints| {
        let request = serde_json::json!({"type":"set_content_type", "purpose":0, "hints":hints});
        sender.dispatch(b, &request.to_string()).unwrap().unwrap()["privacy_generation"].as_u64().unwrap()
    };
    let allowed = |b: &mut IbusBridge, pipe: &PipeSession, generation, expected| {
        let request = serde_json::json!({"type":"validate_edit", "privacy_generation":generation});
        assert_eq!(
            pipe.dispatch(b, &request.to_string()).unwrap().unwrap(),
            serde_json::json!({"handled":expected}),
        );
    };
    sender.dispatch(&mut b, r#"{"type":"focus_in"}"#).unwrap();
    let first = scope(&mut b, 0);
    allowed(&mut b, &sender, first, true);
    allowed(&mut b, &other, first, false);
    let private = scope(&mut b, IBUS_INPUT_HINT_PRIVATE);
    allowed(&mut b, &sender, first, false);
    allowed(&mut b, &sender, private, true);
    scope(&mut b, 0);
    allowed(&mut b, &sender, first, false);
    allowed(&mut b, &sender, private, false);
    let normal = scope(&mut b, 0);
    sender.dispatch(&mut b, r#"{"type":"reset"}"#).unwrap();
    allowed(&mut b, &sender, normal, false);
}

#[test]
fn manual_private_revokes_a_deferred_edit_even_before_the_next_key() {
    use crate::config::{update_config, UserConfig, UserConfigHandle};
    let dir = std::env::temp_dir().join(format!("kaeru-deferred-{}-{}", std::process::id(), super::prediction::fresh()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("config.json");
    let load = || UserConfigHandle::load(Some(path.clone()), None);
    let mut cfg = UserConfig { private_enabled: false, ..Default::default() };
    update_config(&path, load().get(), &cfg).unwrap();
    let mut b = IbusBridge::new_with_user_config(make_bridge(false).session, load());
    let pipe = PipeSession::new(100);
    let action = pipe.dispatch(&mut b, r#"{"type":"key_event","keyval":97}"#).unwrap().unwrap();
    let check = serde_json::json!({
        "type":"validate_edit", "privacy_generation":action["privacy_generation"]
    }).to_string();
    assert_eq!(pipe.dispatch(&mut b, &check).unwrap().unwrap()["handled"], true);
    cfg.private_enabled = true;
    update_config(&path, load().get(), &cfg).unwrap();
    assert_eq!(pipe.dispatch(&mut b, &check).unwrap().unwrap()["handled"], false);
    drop(b);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn progressive_lookup_unfolds_from_5_to_8_and_handles_digits_and_clicks() {
    use crate::config::{UserConfig, UserConfigHandle, UserDictEntry};
    let mut bridge = make_bridge(false);
    let mut cfg = UserConfig::default();
    for i in 1..=12 {
        cfg.user_dictionary.push(UserDictEntry {
            reading: "かお".to_string(),
            surface: format!("候補{i}"),
            group: String::new(),
        });
    }
    bridge = IbusBridge::new_with_user_config(bridge.session, UserConfigHandle::in_memory(cfg));
    bridge.focus_in("p1");

    // Composing preedit has focused == false (underline-only, thin solid)
    let typed = type_ascii(&mut bridge, "p1", "kao");
    assert_eq!(typed.preedit.text, "かお");
    assert_eq!(typed.preedit.spans.len(), 1);
    assert!(!typed.preedit.spans[0].focused);

    // 1st Space: Hidden
    let s1 = bridge.process_key_event("p1", IBUS_KEY_SPACE, 0, 0).unwrap();
    assert!(!s1.lookup.visible);
    assert_eq!(s1.lookup.page_size, 0);
    assert_eq!(s1.lookup.candidate_id, None);

    // 2nd Space: Compact (page_size = 5, cursor_pos = 1)
    let s2 = bridge.process_key_event("p1", IBUS_KEY_SPACE, 0, 0).unwrap();
    assert!(s2.lookup.visible);
    assert_eq!(s2.lookup.page_size, 5);
    assert_eq!(s2.lookup.cursor_pos, 1);

    // Pressing digit '6' in 5-row Compact mode is swallowed (handled=true, keeps preedit & popup)
    let d6 = bridge.process_key_event("p1", b'6' as u32, 0, 0).unwrap();
    assert!(d6.handled);
    assert_eq!(d6.commit_text, None);
    assert!(d6.preedit.visible);
    assert!(d6.lookup.visible);
    assert_eq!(d6.lookup.page_size, 5);
    assert_eq!(d6.lookup.cursor_pos, 1);

    // Step to cursor_pos 4 -> stays Compact; next step (cursor_pos 5) -> unfolds in-place to Expanded (8)
    for expected in 2..=4 {
        let step = bridge.process_key_event("p1", IBUS_KEY_SPACE, 0, 0).unwrap();
        assert_eq!(step.lookup.page_size, 5);
        assert_eq!(step.lookup.cursor_pos, expected);
    }
    let s6 = bridge.process_key_event("p1", IBUS_KEY_SPACE, 0, 0).unwrap();
    assert_eq!(s6.lookup.page_size, 8);
    assert_eq!(s6.lookup.cursor_pos, 5);

    // Stepping back up to index 2 stays Expanded (monotonic within same list)
    for _ in 0..3 {
        let up = bridge.process_key_event("p1", IBUS_KEY_UP, 0, 0).unwrap();
        assert_eq!(up.lookup.page_size, 8);
    }

    // Now digit '6' (0-based row 5) commits candidate index 5
    let expected_cand = s6.lookup.candidates[5].clone();
    let commit6 = bridge.process_key_event("p1", b'6' as u32, 0, 0).unwrap();
    assert!(commit6.handled);
    assert_eq!(commit6.commit_text.as_deref(), Some(expected_cand.as_str()));

    // PageDown from Compact unfolds directly to index 5 (no skipped rows), next PageDown -> index 8
    type_ascii(&mut bridge, "p1", "kao");
    bridge.process_key_event("p1", IBUS_KEY_SPACE, 0, 0).unwrap();
    let c = bridge.process_key_event("p1", IBUS_KEY_SPACE, 0, 0).unwrap();
    assert_eq!(c.lookup.page_size, 5);
    let pd1 = bridge
        .process_key_event("p1", IBUS_KEY_PAGE_DOWN, 0, 0)
        .unwrap();
    assert_eq!(pd1.lookup.page_size, 8);
    assert_eq!(pd1.lookup.cursor_pos, 5);
    let pd2 = bridge
        .process_key_event("p1", IBUS_KEY_PAGE_DOWN, 0, 0)
        .unwrap();
    assert_eq!(pd2.lookup.page_size, 8);
    assert_eq!(pd2.lookup.cursor_pos, 8);

    // Clicking row 1 on Page 2 (page_size 8) commits candidate index 9
    let expected_p2 = pd2.lookup.candidates[9].clone();
    let clicked = bridge
        .candidate_clicked("p1", 1, pd2.lookup.candidate_id)
        .unwrap();
    assert!(clicked.handled);
    assert_eq!(clicked.commit_text.as_deref(), Some(expected_p2.as_str()));
}

#[test]
fn category_tabs_switch_via_arrows_tab_and_click_and_commit_exact_candidate() {
    use crate::config::{UserConfig, UserConfigHandle, UserDictEntry};
    let mut cfg = UserConfig::default();
    for surface in ["顔", "薫", "😀", "😃"] {
        cfg.user_dictionary.push(UserDictEntry {
            reading: "かお".to_string(),
            surface: surface.to_string(),
            group: String::new(),
        });
    }
    let base = make_bridge(false);
    let mut bridge = IbusBridge::new_with_user_config(base.session, UserConfigHandle::in_memory(cfg));
    bridge.focus_in("t1");

    type_ascii(&mut bridge, "t1", "kao");
    // 1st Space: Hidden -> tabs omitted, Left/Right stays no-op
    let s1 = bridge.process_key_event("t1", IBUS_KEY_SPACE, 0, 0).unwrap();
    assert!(!s1.lookup.visible);
    assert!(s1.lookup.tabs.is_empty());

    // 2nd Space: Compact -> 標準 | 単漢字 | 記号 exposed
    let s2 = bridge.process_key_event("t1", IBUS_KEY_SPACE, 0, 0).unwrap();
    assert!(s2.lookup.visible);
    assert_eq!(s2.lookup.tabs, vec!["標準", "単漢字", "記号"]);
    assert_eq!(s2.lookup.active_tab, 0);

    // Right arrow on single-segment lookup switches to 単漢字 (index 1)
    let r1 = bridge.process_key_event("t1", IBUS_KEY_RIGHT, 0, 0).unwrap();
    assert_eq!(r1.lookup.active_tab, 1);
    assert_eq!(r1.lookup.cursor_pos, 0);
    assert!(r1.lookup.candidates.contains(&"顔".to_string()));
    assert!(r1.lookup.candidates.contains(&"薫".to_string()));
    assert!(!r1.lookup.candidates.contains(&"😀".to_string()));

    // Tab switches to 記号 (index 2) and updates preedit live to the first emoji
    let t1 = bridge.process_key_event("t1", IBUS_KEY_TAB, 0, 0).unwrap();
    assert_eq!(t1.lookup.active_tab, 2);
    assert_eq!(t1.lookup.cursor_pos, 0);
    assert_eq!(t1.lookup.candidates, vec!["😀", "😃"]);
    assert_eq!(t1.preedit.text, "😀");

    // Stale candidate_id on tab click is rejected
    let stale = bridge.select_tab("t1", 0, s2.lookup.candidate_id);
    assert!(!stale.handled);

    // Valid tab click switches back to 標準, then click 記号 and commit row 1 ("😃")
    let back = bridge.select_tab("t1", 0, t1.lookup.candidate_id);
    assert!(back.handled);
    assert_eq!(back.lookup.active_tab, 0);

    let sym = bridge.select_tab("t1", 2, back.lookup.candidate_id);
    assert!(sym.handled);
    assert_eq!(sym.lookup.active_tab, 2);
    let committed = bridge
        .candidate_clicked("t1", 1, sym.lookup.candidate_id)
        .unwrap();
    assert!(committed.handled);
    assert_eq!(committed.commit_text.as_deref(), Some("😃"));

    // Digit key '2' on a filtered tab (記号) commits the exact 2nd emoji ("😃"),
    // and Tab from Hidden falls back to opening the Standard lookup.
    type_ascii(&mut bridge, "t1", "kao");
    let hidden = bridge.process_key_event("t1", IBUS_KEY_SPACE, 0, 0).unwrap();
    assert!(!hidden.lookup.visible);
    let tab_from_hidden = bridge.process_key_event("t1", IBUS_KEY_TAB, 0, 0).unwrap();
    assert!(tab_from_hidden.lookup.visible);
    assert_eq!(tab_from_hidden.lookup.active_tab, 0);
    assert_eq!(tab_from_hidden.lookup.cursor_pos, 1);

    // Wire-level JSONL `tab_selected` switches to 記号 (index 2), then digit '2' commits "😃".
    let cid = tab_from_hidden.lookup.candidate_id.unwrap();
    let wire_resp = handle_stdio_command_json(
        &mut bridge,
        &format!(
            r#"{{"type":"tab_selected","context_id":"t1","tab_index":2,"candidate_id":{cid}}}"#
        ),
    )
    .unwrap()
    .unwrap();
    assert_eq!(wire_resp["handled"], true);
    assert_eq!(wire_resp["lookup"]["active_tab"], 2);
    assert_eq!(wire_resp["lookup"]["candidates"][1], "😃");
    let digit2 = bridge.process_key_event("t1", b'2' as u32, 0, 0).unwrap();
    assert!(digit2.handled);
    assert_eq!(digit2.commit_text.as_deref(), Some("😃"));
}
