//! Chaos / Fuzz / Edge-Case resilience tests & Live-Conversion zero-flicker guarantees
//! for `kaeru-ime`'s IBus interaction layer.
use kaeru_ime::dictionary::Dictionary;
use kaeru_ime::engine::Engine;
use kaeru_ime::ibus::{compose_sticky_live_preview, IbusAction, IbusBridge, PreeditBuffer};
use kaeru_ime::interaction::Session;
use std::time::Duration;

fn demo_bridge() -> IbusBridge {
    let engine = Engine::new(Dictionary::demo(), None, Duration::from_millis(50));
    IbusBridge::new(Session::new(engine))
}

const KEY_BACKSPACE: u32 = 0xff08;
const KEY_TAB: u32 = 0xff09;
const KEY_RETURN: u32 = 0xff0d;
const KEY_ESCAPE: u32 = 0xff1b;
const KEY_SPACE: u32 = 0x0020;
const KEY_LEFT: u32 = 0xff51;
const KEY_UP: u32 = 0xff52;
const KEY_RIGHT: u32 = 0xff53;
const KEY_DOWN: u32 = 0xff54;
const KEY_PAGE_UP: u32 = 0xff55;
const KEY_PAGE_DOWN: u32 = 0xff56;
const KEY_F6: u32 = 0xffc3;
const KEY_F7: u32 = 0xffc4;
const KEY_F8: u32 = 0xffc5;
const KEY_F9: u32 = 0xffc6;
const KEY_F10: u32 = 0xffc7;
const KEY_GRAVE: u32 = 0x0060;
const SHIFT_MASK: u32 = 1 << 0;
const MOD1_MASK: u32 = 1 << 3;
const RELEASE_MASK: u32 = 1 << 30;
const PURPOSE_PASSWORD: u32 = 5;
const PURPOSE_FREE_FORM: u32 = 0;

fn assert_action_invariants(act: &IbusAction, step_label: &str) {
    let preedit_len = act.preedit.text.chars().count() as u32;
    assert!(
        act.preedit.cursor_chars <= preedit_len,
        "[{step_label}] cursor_chars ({}) > preedit len ({}) for {:?}",
        act.preedit.cursor_chars,
        preedit_len,
        act.preedit.text
    );
    if !act.preedit.visible {
        assert!(
            act.preedit.text.is_empty(),
            "[{step_label}] invisible preedit had non-empty text {:?}",
            act.preedit.text
        );
    }
    if act.lookup.visible && act.lookup.cursor_visible && !act.lookup.candidates.is_empty() {
        assert!(
            (act.lookup.cursor_pos as usize) < act.lookup.candidates.len(),
            "[{step_label}] lookup cursor_pos ({}) >= len ({})",
            act.lookup.cursor_pos,
            act.lookup.candidates.len()
        );
    }
}

#[test]
fn live_preview_keeps_only_a_matching_converted_prefix_across_three_kana() {
    let mut buf = PreeditBuffer::default();
    let preview = |buf: &PreeditBuffer, reading: &str, surface: &str| {
        let raw = buf.display_text();
        compose_sticky_live_preview(reading, surface, &raw, &buf.kana_for_lookup(true), "")
            .unwrap_or(raw)
    };
    for ch in "kyou".chars() {
        buf.push_char(ch);
    }
    assert_eq!(preview(&buf, "", ""), "きょう");
    assert_eq!(preview(&buf, "きょう", "今日"), "今日");
    buf.push_char('h');
    assert_eq!(preview(&buf, "きょう", "今日"), "今日h");
    buf.backspace();
    buf.backspace();
    assert_eq!(preview(&buf, "きょう", "今日"), "きょ");
    buf.push_char('u');
    assert_eq!(preview(&buf, "", ""), "きょう");
}

#[test]
fn live_conversion_sticky_preview_never_flickers_back_to_raw_hiragana() {
    // User typed `きょうは` -> live-converted to `今日は`.
    // As user types `t`, `e`, `n`, `k`, `i` (`てんき`), preedit MUST keep `今日は` intact!
    assert_eq!(
        compose_sticky_live_preview("きょうは", "今日は", "きょうは", "きょうは", "t"),
        Some("今日はt".to_string())
    );
    assert_eq!(
        compose_sticky_live_preview("きょうは", "今日は", "きょうはて", "きょうはて", ""),
        Some("今日はて".to_string())
    );
    assert_eq!(
        compose_sticky_live_preview("きょうは", "今日は", "きょうはて", "きょうはてん", "n"),
        Some("今日はてn".to_string())
    );
    assert_eq!(
        compose_sticky_live_preview("きょうは", "今日は", "きょうはてん", "きょうはてん", "k"),
        Some("今日はてんk".to_string())
    );
    assert_eq!(
        compose_sticky_live_preview("きょうは", "今日は", "きょうはてんき", "きょうはてんき", ""),
        Some("今日はてんき".to_string())
    );

    // When user backspaces past the converted prefix (`きょうは` -> `きょう`), sticky prefix clears cleanly!
    assert_eq!(
        compose_sticky_live_preview("きょうは", "今日は", "きょう", "きょう", ""),
        None
    );

    // Empty inputs safely return None
    assert_eq!(compose_sticky_live_preview("", "今日は", "きょうは", "きょうは", ""), None);
    assert_eq!(compose_sticky_live_preview("きょうは", "", "きょうは", "きょうは", ""), None);
}

#[test]
fn weird_edge_case_user_sequences_stay_valid_and_recoverable() {
    let mut bridge = demo_bridge();
    let ctx = "edge-ctx";
    assert_action_invariants(&bridge.focus_in(ctx), "focus_in");

    // 1. Spamming control/navigation keys while completely Idle must be harmless & unhandled
    for key in [
        KEY_SPACE,
        KEY_RETURN,
        KEY_BACKSPACE,
        KEY_ESCAPE,
        KEY_TAB,
        KEY_LEFT,
        KEY_RIGHT,
        KEY_UP,
        KEY_DOWN,
        KEY_PAGE_UP,
        KEY_PAGE_DOWN,
        KEY_F6,
        KEY_F7,
    ] {
        let act = bridge.process_key_event(ctx, key, 0, 0).unwrap();
        assert_action_invariants(&act, "idle_spam");
        assert!(!act.preedit.visible);
    }

    // 2. Dangling romaji consonants (`k`, `ky`, `n`, `xtu`) + immediate Enter / Space / Backspace / Escape
    for seq in ["k", "ky", "n", "nn", "xtu", "sh", "ts"] {
        for ch in seq.chars() {
            let act = bridge.process_key_event(ctx, ch as u32, 0, 0).unwrap();
            assert_action_invariants(&act, "dangling_type");
        }
        let act = bridge.process_key_event(ctx, KEY_RETURN, 0, 0).unwrap();
        assert_action_invariants(&act, "dangling_enter");
        assert!(!act.preedit.visible, "Enter must return cleanly to Idle");
    }

    // 3. Rapid Space -> Shift+Left/Right boundary clamp -> Escape -> Backspace past 0
    for ch in "hashi".chars() {
        let act = bridge.process_key_event(ctx, ch as u32, 0, 0).unwrap();
        assert_action_invariants(&act, "type_hashi");
    }
    let conv = bridge.process_key_event(ctx, KEY_SPACE, 0, 0).unwrap();
    assert_action_invariants(&conv, "space_convert");
    for _ in 0..8 {
        assert_action_invariants(
            &bridge.process_key_event(ctx, KEY_LEFT, 0, SHIFT_MASK).unwrap(),
            "shift_left_clamp",
        );
        assert_action_invariants(
            &bridge.process_key_event(ctx, KEY_RIGHT, 0, SHIFT_MASK).unwrap(),
            "shift_right_clamp",
        );
        assert_action_invariants(
            &bridge.process_key_event(ctx, KEY_SPACE, 0, 0).unwrap(),
            "space_cycle",
        );
    }
    let esc = bridge.process_key_event(ctx, KEY_ESCAPE, 0, 0).unwrap();
    assert_action_invariants(&esc, "escape_back_to_composing_or_idle");
    for _ in 0..10 {
        let bs = bridge.process_key_event(ctx, KEY_BACKSPACE, 0, 0).unwrap();
        assert_action_invariants(&bs, "over_backspace");
    }
    let final_act = bridge.reset(ctx);
    assert_action_invariants(&final_act, "final_reset");
    assert!(!final_act.preedit.visible);
}

#[test]
fn chaos_fuzz_600_random_keystrokes_and_context_switches_never_panic_or_corrupt_state() {
    let mut bridge = demo_bridge();
    let contexts = ["app-a", "app-b", "secret-app"];
    for c in contexts {
        assert_action_invariants(&bridge.focus_in(c), "init_focus");
    }

    // Deterministic xorshift64 PRNG so failures are 100% reproducible
    let mut rng: u64 = 0x5EED_CAFE_BEEF_2026;
    let mut next_u64 = || {
        rng ^= rng << 13;
        rng ^= rng >> 7;
        rng ^= rng << 17;
        rng
    };

    let key_pool: &[u32] = &[
        b'a' as u32,
        b'i' as u32,
        b'u' as u32,
        b'e' as u32,
        b'o' as u32,
        b'k' as u32,
        b's' as u32,
        b't' as u32,
        b'n' as u32,
        b'h' as u32,
        b'm' as u32,
        b'y' as u32,
        b'r' as u32,
        b'w' as u32,
        b'g' as u32,
        b'z' as u32,
        b'd' as u32,
        b'p' as u32,
        b'x' as u32,
        b'1' as u32,
        b'9' as u32,
        b'-' as u32,
        b',' as u32,
        b'.' as u32,
        b'/' as u32,
        KEY_SPACE,
        KEY_RETURN,
        KEY_BACKSPACE,
        KEY_ESCAPE,
        KEY_TAB,
        KEY_LEFT,
        KEY_RIGHT,
        KEY_UP,
        KEY_DOWN,
        KEY_PAGE_UP,
        KEY_PAGE_DOWN,
        KEY_F6,
        KEY_F7,
        KEY_F8,
        KEY_F9,
        KEY_F10,
    ];

    let mut cur_ctx = contexts[0];
    for step in 0..600 {
        let r = next_u64();
        match r % 20 {
            0 => {
                // Random context switch
                assert_action_invariants(&bridge.focus_out(cur_ctx), "chaos_focus_out");
                cur_ctx = contexts[(next_u64() as usize) % contexts.len()];
                assert_action_invariants(&bridge.focus_in(cur_ctx), "chaos_focus_in");
            }
            1 => {
                // Random async poll
                let act = bridge.poll(cur_ctx, None).unwrap();
                assert_action_invariants(&act, "chaos_poll");
            }
            2 => {
                // Random surrounding text injection (including emoji & multibyte boundary!)
                let samples = ["", "今日はいい天気。", "ホロライブの配信🔥", "Rust/TS 123"];
                let txt = samples[(next_u64() as usize) % samples.len()];
                let pos = (next_u64() as u32) % 32;
                bridge.set_surrounding_text(cur_ctx, txt, pos);
            }
            3 => {
                // Toggle password mode on `secret-app` and verify zero preedit/commit leak
                let purpose = if cur_ctx == "secret-app" && (r & 64) != 0 {
                    PURPOSE_PASSWORD
                } else {
                    PURPOSE_FREE_FORM
                };
                let act = bridge.set_content_type(cur_ctx, purpose, 0);
                assert_action_invariants(&act, "chaos_content_type");
            }
            4 => {
                // Random Alt+Grave direct/kana toggle or key release noise
                let (kv, st) = if (r & 32) != 0 {
                    (KEY_GRAVE, MOD1_MASK)
                } else {
                    (b'a' as u32, RELEASE_MASK)
                };
                let act = bridge.process_key_event(cur_ctx, kv, 0, st).unwrap();
                assert_action_invariants(&act, "chaos_toggle_or_release");
            }
            5 => {
                // Random mouse click on candidate index (including out-of-range!)
                let idx = (next_u64() as usize) % 20;
                if let Ok(act) = bridge.candidate_clicked(cur_ctx, idx, None) {
                    assert_action_invariants(&act, "chaos_click");
                }
            }
            _ => {
                let kv = key_pool[(next_u64() as usize) % key_pool.len()];
                let st = if (r & 128) != 0 { SHIFT_MASK } else { 0 };
                let act = bridge
                    .process_key_event(cur_ctx, kv, 0, st)
                    .unwrap_or_else(|e| panic!("chaos step {step} key={kv:#x} failed: {e}"));
                assert_action_invariants(&act, &format!("chaos_step_{step}"));
            }
        }
    }

    // Final reset across all contexts must leave every context cleanly Idle
    for c in contexts {
        let act = bridge.reset(c);
        assert_action_invariants(&act, "chaos_final_reset");
        assert!(!act.preedit.visible);
    }
}
