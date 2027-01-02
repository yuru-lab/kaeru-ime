use super::*;

fn sample_action(handled: bool, mode: InputModeKind, commit: Option<&str>) -> IbusAction {
    IbusAction {
        context_id: "win-1-2".to_string(),
        composition_id: 7,
        handled,
        dismiss_ui: false,
        delete_surrounding_chars: 0,
        delete_expected_text: None,
        commit_id: None,
        allow_host_text: false,
        privacy_generation: 1,
        commit_text: commit.map(str::to_string),
        preedit: PreeditView::default(),
        lookup: LookupView::default(),
        poll_after_ms: None,
        poll_id: None,
        state: InputStateSync {
            mode,
            direct_mode: false,
        },
    }
}

#[test]
fn sync_edit_session_defers_to_async_on_tf_e_synchronous_and_com_errors() {
    // S_OK (0) and TF_S_ASYNC (0x00040300) succeeded -> no retry needed.
    assert!(
        !needs_async_edit_session(Ok(0)),
        "RequestEditSession Ok(S_OK) must NOT schedule a redundant async edit session (invariant #2)"
    );
    assert!(
        !needs_async_edit_session(Ok(0x0004_0300)),
        "RequestEditSession Ok(TF_S_ASYNC) already queued asynchronously -> must NOT retry"
    );

    // Ok(TF_E_SYNCHRONOUS) is the exact windows 0.58 return when a host refuses a sync lock.
    assert!(
        needs_async_edit_session(Ok(TF_E_SYNCHRONOUS_HR)),
        "RequestEditSession Ok(TF_E_SYNCHRONOUS=0x80040208) MUST trigger TF_ES_ASYNCDONTCARE retry \
         so live-conversion Enter commits are never silently dropped (docs/models/windows-tsf-composition.md invariant #2)"
    );

    // Other failing phrSession HRESULT (e.g. TF_E_NOLOCK = 0x80040201) and outer COM Err must also retry.
    assert!(
        needs_async_edit_session(Ok(0x8004_0201u32 as i32)),
        "RequestEditSession Ok(TF_E_NOLOCK) MUST trigger async retry"
    );
    assert!(
        needs_async_edit_session(Err(0x8000_4005u32 as i32)),
        "RequestEditSession Err(E_FAIL) MUST trigger async retry"
    );
}

#[test]
fn commit_enter_uses_extended_timeout_while_composing_or_converting() {
    let bare = ImeModifiers::default();
    let shift = ImeModifiers {
        shift: true,
        ..Default::default()
    };
    let ctrl = ImeModifiers {
        ctrl: true,
        ..Default::default()
    };
    let alt = ImeModifiers {
        alt: true,
        ..Default::default()
    };

    assert_eq!(
        key_request_timeout_ms(
            ImeKey::Enter,
            bare,
            InputModeKind::Composing {
                has_predictions: true,
                temp_ascii: false
            },
            true
        ),
        COMMIT_IO_TIMEOUT_MS,
        "Composing Enter must use COMMIT_IO_TIMEOUT_MS ({COMMIT_IO_TIMEOUT_MS}ms) above live_convert_v2 max 1600ms budget"
    );
    assert_eq!(
        key_request_timeout_ms(ImeKey::Enter, bare, InputModeKind::Converting, true),
        COMMIT_IO_TIMEOUT_MS,
        "Converting Enter must use COMMIT_IO_TIMEOUT_MS"
    );
    assert_eq!(
        key_request_timeout_ms(ImeKey::Enter, shift, InputModeKind::Idle, true),
        COMMIT_IO_TIMEOUT_MS,
        "Shift+Enter with an active non-ghost composition must use COMMIT_IO_TIMEOUT_MS even if mode_kind drifted"
    );
    assert_eq!(
        key_request_timeout_ms(ImeKey::Enter, bare, InputModeKind::Idle, false),
        DEFAULT_IO_TIMEOUT_MS,
        "Idle Enter without composition keeps DEFAULT_IO_TIMEOUT_MS"
    );
    assert_eq!(
        key_request_timeout_ms(ImeKey::Enter, ctrl, InputModeKind::Converting, true),
        DEFAULT_IO_TIMEOUT_MS,
        "Ctrl+Enter keeps DEFAULT_IO_TIMEOUT_MS"
    );
    assert_eq!(
        key_request_timeout_ms(ImeKey::Enter, alt, InputModeKind::Converting, true),
        DEFAULT_IO_TIMEOUT_MS,
        "Alt+Enter keeps DEFAULT_IO_TIMEOUT_MS"
    );
    assert_eq!(
        key_request_timeout_ms(
            ImeKey::Char('a'),
            bare,
            InputModeKind::Composing {
                has_predictions: false,
                temp_ascii: false
            },
            true
        ),
        DEFAULT_IO_TIMEOUT_MS,
        "Regular character typing keeps DEFAULT_IO_TIMEOUT_MS"
    );
}

#[test]
fn test_key_down_always_eats_enter_and_escape_when_non_ghost_composition_is_active() {
    let modes = [
        InputModeKind::Idle,
        InputModeKind::ZeroQuery { expanded: false },
        InputModeKind::ZeroQuery { expanded: true },
        InputModeKind::Composing {
            has_predictions: false,
            temp_ascii: false,
        },
        InputModeKind::Composing {
            has_predictions: true,
            temp_ascii: true,
        },
        InputModeKind::Converting,
    ];
    let safe_mods = [
        ImeModifiers::default(),
        ImeModifiers {
            shift: true,
            ..Default::default()
        },
    ];

    for mode in modes {
        for mods in safe_mods {
            for can_io in [true, false] {
                for direct in [false, true] {
                    for key in [ImeKey::Enter, ImeKey::Escape] {
                        let d = decide_test_key_down(mode, direct, true, true, can_io, key, mods);
                        assert!(
                            d.eat_key,
                            "OnTestKeyDown MUST eat {key:?} (mods={mods:?}) when a non-ghost \
                             composition is active regardless of mode={mode:?}, direct={direct}, \
                             can_io={can_io} (docs/models/windows-tsf-composition.md invariant #1)"
                        );
                        assert!(
                            !d.dismiss_zero_query,
                            "Active composition Enter/Escape must not take the ZeroQuery pass-through branch"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn test_key_down_preserves_idle_enter_passthrough_and_modifier_shortcuts() {
    let bare = ImeModifiers::default();

    // Idle without composition: Enter passes through as a normal newline and clears idle context.
    let idle_enter = decide_test_key_down(
        InputModeKind::Idle,
        false,
        false,
        false,
        true,
        ImeKey::Enter,
        bare,
    );
    assert_eq!(
        idle_enter,
        TestKeyDownDecision {
            eat_key: false,
            clear_idle_context: true,
            dismiss_zero_query: false,
        },
        "Idle Enter without active composition must pass through to insert a newline"
    );

    // Pure-ghost composition (has_active_composition=false, has_any_composition=true) in ZeroQuery
    // must still dismiss and pass Enter through cleanly.
    let ghost_enter = decide_test_key_down(
        InputModeKind::ZeroQuery { expanded: false },
        false,
        false,
        true,
        true,
        ImeKey::Enter,
        bare,
    );
    assert_eq!(
        ghost_enter,
        TestKeyDownDecision {
            eat_key: false,
            clear_idle_context: true,
            dismiss_zero_query: true,
        },
        "Pure-ghost ZeroQuery Enter must dismiss ghost and pass newline through"
    );

    // Ctrl+Enter / Alt+Enter follow InputKeyFsm rules (not unconditionally eaten when Idle or !can_io).
    let ctrl = ImeModifiers {
        ctrl: true,
        ..Default::default()
    };
    let alt = ImeModifiers {
        alt: true,
        ..Default::default()
    };
    let ctrl_enter_idle = decide_test_key_down(
        InputModeKind::Idle,
        false,
        true,
        true,
        true,
        ImeKey::Enter,
        ctrl,
    );
    assert!(
        !ctrl_enter_idle.eat_key,
        "Ctrl+Enter in Idle must follow InputKeyFsm (PassThrough), not bare-Enter override"
    );
    let alt_enter_composing = decide_test_key_down(
        InputModeKind::Composing {
            has_predictions: false,
            temp_ascii: false,
        },
        false,
        true,
        true,
        true,
        ImeKey::Enter,
        alt,
    );
    assert!(
        !alt_enter_composing.eat_key,
        "Alt+Enter in Composing must follow InputKeyFsm (PassThrough)"
    );
    let ctrl_enter_converting = decide_test_key_down(
        InputModeKind::Converting,
        false,
        true,
        true,
        true,
        ImeKey::Enter,
        ctrl,
    );
    assert!(
        ctrl_enter_converting.eat_key,
        "Ctrl+Enter in Converting must follow InputKeyFsm (ConvertingPartialCommit)"
    );
    let ctrl_enter_converting_cooldown = decide_test_key_down(
        InputModeKind::Converting,
        false,
        true,
        true,
        false,
        ImeKey::Enter,
        ctrl,
    );
    assert!(
        !ctrl_enter_converting_cooldown.eat_key,
        "Ctrl+Enter in Converting respects can_attempt_io cooldown via InputKeyFsm"
    );
}

#[test]
fn key_down_enter_locally_commits_active_composition_on_ipc_failure_or_desync() {
    let bare = ImeModifiers::default();
    let shift = ImeModifiers {
        shift: true,
        ..Default::default()
    };

    for mods in [bare, shift] {
        // 1. IPC timeout / disconnect / cooldown / rejected envelope (response = None)
        let on_none = resolve_key_down_outcome(
            ImeKey::Enter,
            mods,
            true,
            "今日は晴れ",
            "win-1-2",
            false,
            None,
        );
        match on_none {
            KeyDownOutcome::ApplyLocalRecovery { action, send_reset } => {
                assert!(send_reset, "Local Enter recovery must notify server with reset");
                assert!(action.handled, "Local recovery action must be marked handled");
                assert!(action.dismiss_ui, "Local recovery action must dismiss popup UI");
                assert_eq!(
                    action.commit_text.as_deref(),
                    Some("今日は晴れ"),
                    "Local recovery must commit last_preedit instead of dropping text"
                );
                assert!(!action.preedit.visible, "Local recovery must clear preedit");
                assert_eq!(
                    action.state.mode,
                    InputModeKind::Idle,
                    "Local recovery must reset client mode_kind to Idle"
                );
                assert_eq!(action.context_id, "win-1-2");
            }
            other => panic!(
                "Expected ApplyLocalRecovery for Enter (mods={mods:?}) on IPC None with active \
                 composition, got {other:?} (leaking Enter would insert a newline!)"
            ),
        }

        // 2. Desynced server response: !handled && commit_text.is_none() (e.g. server already Idle)
        let desync = sample_action(false, InputModeKind::Idle, None);
        let on_desync = resolve_key_down_outcome(
            ImeKey::Enter,
            mods,
            true,
            "変換結果",
            "win-1-2",
            false,
            Some(desync),
        );
        match on_desync {
            KeyDownOutcome::ApplyLocalRecovery { action, send_reset } => {
                assert!(send_reset);
                assert_eq!(action.commit_text.as_deref(), Some("変換結果"));
                assert_eq!(action.state.mode, InputModeKind::Idle);
            }
            other => panic!(
                "Expected ApplyLocalRecovery for Enter (mods={mods:?}) on desynced !handled \
                 server reply with active composition, got {other:?}"
            ),
        }
    }

    // 3. Normal handled server response applies directly without local override.
    let server_commit = sample_action(true, InputModeKind::Idle, Some("東京"));
    let on_ok = resolve_key_down_outcome(
        ImeKey::Enter,
        bare,
        true,
        "とうきょう",
        "win-1-2",
        false,
        Some(server_commit.clone()),
    );
    assert_eq!(
        on_ok,
        KeyDownOutcome::ApplyServerAction {
            action: server_commit,
            consumed: true,
        },
        "Normal handled server commit must apply directly"
    );

    // 4. Without an active non-ghost composition, Enter on IPC None still passes through.
    let idle_none = resolve_key_down_outcome(
        ImeKey::Enter,
        bare,
        false,
        "",
        "win-1-2",
        false,
        None,
    );
    assert_eq!(
        idle_none,
        KeyDownOutcome::PassThrough,
        "Enter without active composition must PassThrough on IPC None"
    );
}

#[test]
fn key_down_escape_locally_cancels_active_composition_on_ipc_failure_or_desync() {
    let bare = ImeModifiers::default();

    for response in [None, Some(sample_action(false, InputModeKind::Idle, None))] {
        let outcome = resolve_key_down_outcome(
            ImeKey::Escape,
            bare,
            true,
            "みかくてい",
            "win-1-2",
            false,
            response.clone(),
        );
        match outcome {
            KeyDownOutcome::ApplyLocalRecovery { action, send_reset } => {
                assert!(send_reset, "Local Escape cancel must send fire-and-forget reset");
                assert!(action.handled);
                assert!(action.dismiss_ui);
                assert_eq!(
                    action.commit_text, None,
                    "Escape local cancel must NOT commit preedit text"
                );
                assert!(!action.preedit.visible, "Escape local cancel must clear preedit");
                assert_eq!(action.state.mode, InputModeKind::Idle);
            }
            other => panic!(
                "Expected ApplyLocalRecovery for Escape on response={response:?} with active \
                 composition, got {other:?}"
            ),
        }
    }

    // Escape with Ctrl modifier must NOT trigger local cancel override.
    let ctrl = ImeModifiers {
        ctrl: true,
        ..Default::default()
    };
    assert_eq!(
        resolve_key_down_outcome(ImeKey::Escape, ctrl, true, "test", "win-1-2", false, None),
        KeyDownOutcome::PassThrough
    );
}

#[test]
fn reconcile_poll_action_never_downgrades_mode_to_idle_while_composition_is_active() {
    let composing = InputModeKind::Composing {
        has_predictions: false,
        temp_ascii: false,
    };
    let composing_with_preds = InputModeKind::Composing {
        has_predictions: true,
        temp_ascii: false,
    };

    // Unhandled poll returning Idle or ZeroQuery MUST preserve current_mode when composition is active.
    let unhandled_idle = sample_action(false, InputModeKind::Idle, None);
    assert_eq!(
        reconcile_poll_action(composing, true, &unhandled_idle),
        composing,
        "Unhandled poll with mode=Idle must NOT downgrade Composing while non-ghost composition is active"
    );
    assert_eq!(
        reconcile_poll_action(InputModeKind::Converting, true, &unhandled_idle),
        InputModeKind::Converting,
        "Unhandled poll with mode=Idle must NOT downgrade Converting while non-ghost composition is active"
    );

    let unhandled_zq = sample_action(false, InputModeKind::ZeroQuery { expanded: false }, None);
    assert_eq!(
        reconcile_poll_action(composing, true, &unhandled_zq),
        composing,
        "Unhandled poll with mode=ZeroQuery must NOT downgrade Composing while non-ghost composition is active"
    );

    // Unhandled poll that stays Composing/Converting updates metadata (e.g. has_predictions).
    let unhandled_composing = sample_action(false, composing_with_preds, None);
    assert_eq!(
        reconcile_poll_action(composing, true, &unhandled_composing),
        composing_with_preds,
        "Unhandled poll staying in Composing/Converting may update mode metadata"
    );

    // Handled poll (goes through apply_action_with_context) is authoritative even to Idle.
    let handled_idle = sample_action(true, InputModeKind::Idle, None);
    assert_eq!(
        reconcile_poll_action(composing, true, &handled_idle),
        InputModeKind::Idle,
        "Handled poll returning Idle reconciles composition and updates mode_kind to Idle"
    );

    // When NO non-ghost composition is active, unhandled Idle updates mode_kind normally.
    assert_eq!(
        reconcile_poll_action(
            InputModeKind::ZeroQuery { expanded: false },
            false,
            &unhandled_idle
        ),
        InputModeKind::Idle,
        "Without active composition, unhandled poll may update mode_kind to Idle"
    );
}

#[test]
fn parse_action_response_rejects_non_action_envelopes_and_accepts_valid_actions() {
    let invalid_envelopes = [
        (r#"{"type":"error","error":"invalid command"}"#, "error envelope"),
        (r#"{"type":"surrounding_ok"}"#, "surrounding_ok ack"),
        (r#"{"type":"shutdown"}"#, "shutdown envelope"),
        (
            r#"{"type":"status","handled":true}"#,
            "management response with a boolean handled",
        ),
        (r#"{}"#, "empty JSON object"),
        (r#"{"context_id":"win-1-2"}"#, "object missing handled bool"),
        (r#"{"handled":"yes"}"#, "object with non-boolean handled"),
        (r#"[]"#, "JSON array"),
        (r#"not json"#, "malformed JSON"),
    ];

    for (raw, label) in invalid_envelopes {
        let res = parse_action_response(raw);
        assert!(
            res.is_err(),
            "parse_action_response MUST reject {label} ({raw}), got Ok({res:?}) \
             (docs/models/windows-tsf-composition.md invariant #4)"
        );
    }

    // Missing authorization fields must leave access disabled.
    let valid = r#"{"context_id":"win-1-2","composition_id":3,"handled":true,"dismiss_ui":false,"delete_surrounding_chars":0,"delete_expected_text":null,"commit_text":"今日は","preedit":{"visible":false,"text":"","cursor_chars":0,"spans":[],"ghost_display":null},"lookup":{"visible":false,"page_size":0,"cursor_pos":0,"cursor_visible":true,"compact_chip":false,"candidates":[],"annotations":[],"phase":"","detail":""},"poll_after_ms":null,"state":{"mode":{"kind":"idle"},"direct_mode":false}}"#;
    let act = parse_action_response(valid)
        .expect("parse_action_response must accept valid serialized IbusAction");
    assert!(act.handled);
    assert_eq!(act.commit_text.as_deref(), Some("今日は"));
    assert_eq!(act.state.mode, InputModeKind::Idle);
    assert!(
        !act.allow_host_text,
        "missing permission must deny host text"
    );
    assert_eq!(
        act.privacy_generation, 0,
        "missing generation must not authorize edits"
    );

    // Ack helper matches surrounding_ok and rejects errors.
    assert!(is_ack_response(r#"{"type":"surrounding_ok"}"#));
    assert!(!is_ack_response(r#"{"type":"error","error":"boom"}"#));
}

#[test]
fn namespaced_actions_preserve_authorization_ids_and_candidate_display() {
    let fixtures: serde_json::Value =
        serde_json::from_str(include_str!("../../../../tests/fixtures/ime-actions.json"))
            .expect("check the JSON syntax in ime-actions.json");
    let parse = |name: &str| {
        let action = parse_action_response(&fixtures[name].to_string()).unwrap_or_else(|err| {
            panic!("check {name} in ime-actions.json against IbusAction, got {err}")
        });
        assert!(action.handled, "check handled on the {name} action");
        assert_eq!(
            action.context_id, "default",
            "check pipe namespace removal for {name}"
        );
        action
    };
    let composing = parse("preedit");
    assert!(
        composing.allow_host_text,
        "check permission on the public field reply"
    );
    assert_eq!(composing.privacy_generation, 4_294_967_298);
    assert_eq!(composing.composition_id, 4_294_967_297);
    assert_eq!(composing.poll_id, Some(u64::MAX));
    assert_eq!(composing.poll_after_ms, Some(500));
    assert!(composing.preedit.visible);
    assert_eq!(composing.preedit.text, "あめ");
    assert_eq!(composing.preedit.cursor_chars, 2);

    let selected = parse("selected");
    assert!(
        !selected.allow_host_text,
        "only content type replies may grant host text"
    );
    assert_eq!(selected.composition_id, composing.composition_id);
    assert_eq!(selected.privacy_generation, composing.privacy_generation);
    assert_eq!(selected.lookup.candidate_id, Some(4_294_967_299));
    assert!(selected.lookup.visible && selected.lookup.cursor_visible);
    assert_eq!(selected.lookup.cursor_pos, 1);
    assert_eq!(selected.lookup.candidates, ["雨", "飴", "あめ", "アメ"]);
    assert_eq!(selected.preedit.text, "飴");

    let commit = parse("commit");
    assert_eq!(commit.composition_id, composing.composition_id);
    assert_eq!(
        commit.commit_id,
        Some(4_294_967_300),
        "check commit_id decoding preserves all 64 bits"
    );
    assert_eq!(commit.commit_text.as_deref(), Some("飴"));
    assert_eq!(commit.privacy_generation, composing.privacy_generation);
    assert!(!commit.lookup.visible && !commit.preedit.visible);

    let protected = parse("protected");
    assert!(
        !protected.allow_host_text,
        "password fields must deny host text"
    );
    assert_eq!(protected.privacy_generation, 4_294_967_302);
    assert_eq!(protected.composition_id, 4_294_967_301);
}

#[test]
fn pending_reset_arms_on_disconnected_notify_and_clears_only_after_confirmed_flush() {
    // Disconnected / cooldown / full-queue fire-and-forget reset MUST arm pending_reset.
    assert!(
        next_pending_reset_after_notify(false, false),
        "Failed fire-and-forget reset (pipe disconnected/cooldown/queue-full) MUST arm pending_reset \
         so tsf-server resets stale Composing on reconnect (docs/models/windows-tsf-composition.md invariant #7)"
    );
    // Queued fire-and-forget reset on a healthy connected pipe leaves pending_reset false.
    assert!(
        !next_pending_reset_after_notify(false, true),
        "Queued fire-and-forget reset with no prior pending_reset leaves pending_reset=false"
    );
    // An already-armed pending_reset stays armed until a synchronous flush is confirmed.
    assert!(
        next_pending_reset_after_notify(true, true),
        "Already-armed pending_reset must remain armed until confirmed by synchronous OnKeyDown flush"
    );
    assert!(
        next_pending_reset_after_notify(true, false),
        "Already-armed pending_reset remains armed when notify fails"
    );

    // Synchronous OnKeyDown flush clears pending_reset ONLY when server replies cleanly.
    assert!(
        !next_pending_reset_after_flush(true),
        "Confirmed synchronous reset reply must clear pending_reset"
    );
    assert!(
        next_pending_reset_after_flush(false),
        "Failed synchronous reset flush must keep pending_reset armed for retry on next keystroke"
    );
}

#[test]
fn commit_requires_existing_composition_prevents_async_server_duplicate_without_blocking_idle_literals()
{
    // 1. Server commit scheduled while a non-ghost composition is active MUST require existing
    //    composition so OnCompositionTerminated/OnSetFocus/Deactivate before async DoEditSession
    //    never falls through to insertion at the selection and duplicates committed text.
    assert!(
        commit_requires_existing_composition(false, true, true, false),
        "Server commit against an active non-ghost composition MUST set only_if_composing=true \
         to prevent duplicate insertion at the selection if deferred asynchronously (invariant #5)"
    );

    // 2. Rapid subsequent Idle literal commit (e.g. Space -> "　") queued behind an already
    //    queued async composition commit MUST still insert via insertion at the selection.
    assert!(
        !commit_requires_existing_composition(false, true, true, true),
        "Subsequent Idle literal commit while async_commit_queued=true must NOT be suppressed"
    );

    // 3. Normal Idle literal commit / ZeroQueryAccept / Direct English Tab suffix with no active
    //    composition MUST insert via insertion at the selection.
    assert!(
        !commit_requires_existing_composition(false, true, false, false),
        "Idle literal commit without active composition must allow insertion at the selection"
    );

    // 4. Explicit local recovery ALWAYS requires existing composition even if async_commit_queued.
    assert!(
        commit_requires_existing_composition(true, true, true, true),
        "Explicit local recovery must always require existing composition to prevent double commit"
    );
    assert!(
        commit_requires_existing_composition(true, false, false, false),
        "Explicit local recovery always preserves explicit_only_if_composing=true"
    );

    // 5. Non-commit preedit updates do not set only_if_composing.
    assert!(
        !commit_requires_existing_composition(false, false, true, false),
        "Preedit-only updates without commit_text do not require existing composition"
    );

    // Derive pending status from the queue, including after a synchronous partial commit.
    let mut edits = EditQueue::default();
    let mut generation = EditGeneration::default();
    let mut edit = |text| PendingEdit {
        action: sample_action(true, InputModeKind::Idle, text),
        generation: generation.next_render(),
        poll_focus: None,
        only_if_composing: false,
    };
    let a = edit(Some("甲"));
    let owner = a.generation;
    assert!(edits.enqueue(a));
    assert!(edits.has_commit());
    assert!(!edits.enqueue(edit(None)));
    assert!(!edits.enqueue(edit(Some("乙"))), "B must not request a sync lock ahead of deferred A");
    for expected in ["甲", "乙"] {
        let write = edits.take(owner).unwrap();
        assert!(!write.only_if_composing);
        assert_eq!(write.action.commit_text.as_deref(), Some(expected));
    }
    assert!(edits.take(owner).is_none());
    assert!(!edits.has_commit());
    let next = edit(Some("丙"));
    let next_owner = next.generation;
    assert!(edits.enqueue(next));
    assert!(edits.take(owner).is_none());
    assert!(!edits.abandon(owner));
    assert!(edits.abandon(next_owner));
    assert!(!edits.has_commit());
    assert!(edits.take(next_owner).is_none());
}

#[test]
fn popup_ui_helpers_match_macos_layout_and_contrast_rules() {
    // DWM AccentColor is 0xAABBGGRR
    assert_eq!(parse_dwm_accent_colorref(0x00FF_7A00), None); // alpha == 0
    assert_eq!(parse_dwm_accent_colorref(0xFFFF_7A00), Some((0x00, 0x7A, 0xFF))); // macOS blue
    assert!(!accent_uses_dark_text(0, 122, 255)); // blue -> white text
    assert!(!accent_uses_dark_text(10, 132, 255)); // dark-mode blue -> white text
    assert!(accent_uses_dark_text(255, 214, 10)); // bright yellow -> dark text
    assert!(accent_uses_dark_text(180, 235, 200)); // pale mint -> dark text

    // Footer omitted on 1-page popups, shown when > 1 page
    assert!(!popup_has_footer(0, 5));
    assert!(!popup_has_footer(5, 5));
    assert!(popup_has_footer(6, 5));
    assert!(!popup_has_footer(8, 8));
    assert!(popup_has_footer(9, 8));

    // Inset row dividers skipped around selected and hovered rows and after last row
    assert!(popup_draw_row_divider(0, 5, Some(2), None));
    assert!(!popup_draw_row_divider(1, 5, Some(2), None)); // above selected
    assert!(!popup_draw_row_divider(2, 5, Some(2), None)); // below selected
    assert!(popup_draw_row_divider(3, 5, Some(2), None));
    assert!(!popup_draw_row_divider(4, 5, Some(2), None)); // last row
    assert!(!popup_draw_row_divider(0, 5, None, Some(1))); // above hovered
    assert!(!popup_draw_row_divider(1, 5, None, Some(1))); // below hovered
}

#[test]
fn direct_typing_stays_native_while_tab_can_accept_consecutive_predictions() {
    for can_io in [false, true] {
        for key in [ImeKey::Char('a'), ImeKey::Char('Z'), ImeKey::DigitSelect(0, '1'),
                    ImeKey::Space, ImeKey::Backspace, ImeKey::Enter] {
            let mods = ImeModifiers { shift: key == ImeKey::Char('Z'), ..Default::default() };
            assert!(observe_direct_key(key, mods));
            assert!(!decide_test_key_down(InputModeKind::Idle, true, false, false, can_io, key, mods).eat_key);
            assert!(!observe_direct_key(key, ImeModifiers { ctrl: true, ..mods }));
        }
    }
    for (mode, direct) in [(InputModeKind::Idle, true), (InputModeKind::ZeroQuery { expanded: false }, false)] {
        let mods = ImeModifiers::default();
        assert!(decide_test_key_down(mode, direct, false, false, true, ImeKey::Tab, mods).eat_key);
        assert!(!observe_direct_key(ImeKey::Tab, mods));
        assert!(!commit_requires_existing_composition(false, true, false, false));
    }
}

#[test]
fn poll_and_lookup_ids_survive_wire_decode_without_truncation() {
    let line = r#"{"handled":false,"poll_after_ms":10,"poll_id":18446744073709551615,"lookup":{"visible":true,"page_size":8,"cursor_pos":0,"candidate_id":4294967297}}"#;
    let action = parse_action_response(line).unwrap();
    let wire = serde_json::to_value(action).unwrap();
    assert_eq!(wire["poll_id"], u64::MAX);
    assert_eq!(wire["lookup"]["candidate_id"], 4_294_967_297_u64);
}

#[test]
fn foreground_requires_both_signals_and_rejects_stale_polls() {
    use FocusEvent::{Profile, Thread};

    let signals: [fn(bool) -> FocusEvent; 2] = [Profile, Thread];
    for [first, second] in [signals, [signals[1], signals[0]]] {
        let mut focus = UiFocus::default();
        assert!(!focus.active());
        assert!(!focus.update(first(true)));
        assert!(!focus.active(), "only one signal was restored");
        assert!(!focus.update(second(true)));
        let shown = focus;
        let mut edit = PendingEdit {
            action: IbusAction::default(),
            generation: EditGeneration::default(),
            poll_focus: Some(shown),
            only_if_composing: false,
        };
        assert!(edit.can_render(focus));
        assert!(
            !focus.update(first(true)),
            "duplicate gain dismissed the UI"
        );
        assert!(focus.accepts(shown));
        assert!(focus.update(first(false)), "first loss must retire the UI");
        assert!(!focus.active());
        assert!(!focus.update(second(false)), "UI already retired");
        assert!(!focus.update(first(true)));
        assert!(!focus.active(), "the other signal is still absent");
        assert!(!focus.update(second(true)));
        assert!(focus.active(), "new UI work should resume");
        assert!(
            !edit.can_render(focus),
            "earlier poll survived a focus round trip"
        );
        edit.poll_focus = None;
        assert!(
            edit.can_render(focus),
            "user input was retired with a prediction"
        );
    }
}

#[test]
fn stale_timer_does_not_take_the_current_poll() {
    let mut timer = Some((23, Some(4_294_967_297)));
    assert_eq!(take_poll(&mut timer, 22), None);
    assert_eq!(take_poll(&mut timer, 23), Some(Some(4_294_967_297)));
    assert_eq!(take_poll(&mut timer, 23), None);
    assert_eq!(take_poll(&mut Some((24, None)), 24), Some(None));
}

#[test]
fn wheel_requires_a_visible_page_painted_before_the_event() {
    let mut page = LookupView::default();
    assert!(!page.accepts_pointer(Some(20), 21), "hidden popup paged");
    page.visible = true;
    assert!(!page.accepts_pointer(None, 21), "unpainted popup paged");
    assert!(
        !page.accepts_pointer(Some(22), 21),
        "stale wheel paged a new popup"
    );
    assert!(
        page.accepts_pointer(Some(22), 23),
        "fresh wheel was ignored"
    );
}

#[test]
fn popup_click_requires_a_painted_page_and_a_real_row() {
    let page = LookupView {
        visible: true,
        page_size: 2,
        cursor_pos: 2,
        candidates: vec!["a".into(), "b".into(), "c".into()],
        ..LookupView::default()
    };
    assert!(!page.accepts_click(0, None, 21), "page is awaiting paint");
    assert!(
        !page.accepts_click(0, Some(20), 19),
        "queued for the previous page"
    );
    assert!(
        !page.accepts_click(0, Some(20), 20),
        "same tick is ambiguous"
    );
    assert!(
        !page.accepts_click(1, Some(20), 21),
        "footer on the last page"
    );
    assert!(
        page.accepts_click(0, Some(20), 21),
        "first row on the last page"
    );
    assert!(page.accepts_click(0, Some(i32::MAX), i32::MIN), "tick wrap");
}

#[test]
fn typed_preedit_survives_a_poll_then_focus_loss_before_the_write_lock() {
    let mut focus = UiFocus::default();
    focus.update(FocusEvent::Profile(true));
    focus.update(FocusEvent::Thread(true));
    let mut queue = EditQueue::default();
    let mut generation = EditGeneration::default();
    assert!(queue.begin_render(&mut generation, None));
    let owner = generation;
    let mut action = sample_action(true, InputModeKind::Idle, None);
    action.preedit.visible = true;
    action.preedit.text = "か".into();
    assert!(queue.enqueue(PendingEdit {
        action: action.clone(),
        generation: owner,
        poll_focus: None,
        only_if_composing: false,
    }));
    let commit = sample_action(true, InputModeKind::Idle, Some("確定"));
    let mut probe = generation;
    assert!(
        queue.begin_render(&mut probe, Some(&commit)),
        "poll commit was blocked"
    );
    action.preedit.text = "蚊".into();
    if queue.begin_render(&mut generation, Some(&action)) {
        queue.enqueue(PendingEdit {
            action,
            generation,
            poll_focus: Some(focus),
            only_if_composing: false,
        });
    }
    focus.update(FocusEvent::Thread(false));
    focus.update(FocusEvent::Thread(true));
    let write = queue.take(owner).expect("poll removed the queued input");
    assert_eq!(
        write.action.preedit.text, "か",
        "poll replaced the typed reading"
    );
    assert!(
        write.generation.allows(generation, true, false),
        "poll invalidated the input generation"
    );
    assert!(write.can_render(focus), "focus loss retired user input");
    assert!(queue.take(owner).is_none(), "stale poll remained queued");
    assert!(
        queue.begin_render(&mut generation, Some(&write.action)),
        "fresh poll blocked after drain"
    );
}

#[test]
fn deferred_poll_cannot_overwrite_newer_text_but_a_queued_commit_survives() {
    let mut current = EditGeneration::default();
    let poll = current.next_render();
    assert!(poll.allows(current, true, false));
    current.next_render();
    assert!(
        !poll.allows(current, true, false),
        "a new render supersedes the poll"
    );
    assert!(
        poll.allows(current, true, true),
        "same-field commits must run in order"
    );
}

#[test]
fn blocked_fields_and_context_round_trips_reject_every_deferred_edit() {
    let mut current = EditGeneration::default();
    let queued = current.next_render();
    for commit in [false, true] {
        assert!(
            !queued.allows(current, false, commit),
            "disabled or sensitive target"
        );
    }
    current.change_context();
    current.change_context();
    for commit in [false, true] {
        assert!(
            !queued.allows(current, true, commit),
            "A to B to A must invalidate old work"
        );
    }
}

#[test]
fn guarded_replacement_checks_scalar_count_before_using_utf16_range() {
    let mut action = sample_action(true, InputModeKind::Idle, Some("新しい文"));
    action.delete_surrounding_chars = 2;
    assert!(action.replacement_guard().is_none());
    action.delete_expected_text = Some("𠮷野".into());
    assert_eq!(
        action.replacement_guard(),
        Some(vec![0xd842, 0xdfb7, 0x91ce])
    );
    action.delete_surrounding_chars = 3;
    assert!(action.replacement_guard().is_none());
    action.delete_expected_text = Some("か\u{3099}き".into());
    assert_eq!(action.replacement_guard().unwrap().len(), 3);
    action.commit_text = None;
    assert!(action.replacement_guard().is_none());
}


#[test]
fn enter_recovery_requires_the_same_authorization_for_preedit_permission_and_key() {
    let permission = sample_action(true, InputModeKind::Idle, None);
    let mut reply = sample_action(false, InputModeKind::Idle, None);
    assert!(permission.can_recover_preedit(1, Some(&reply)));
    assert!(!permission.can_recover_preedit(0, Some(&reply)));
    assert!(!permission.can_recover_preedit(2, Some(&reply)));
    assert!(!permission.can_recover_preedit(1, None));
    reply.privacy_generation = 2;
    assert!(!permission.can_recover_preedit(1, Some(&reply)));
}

#[test]
fn popup_tab_helpers_partition_and_hit_test_segments_cleanly() {
    let mut lk = LookupView::default();
    assert!(!popup_has_tabs(&lk));
    lk.tabs = vec!["標準".into()];
    assert!(!popup_has_tabs(&lk));
    lk.tabs = vec!["標準".into(), "単漢字".into(), "記号".into()];
    assert!(popup_has_tabs(&lk));
    lk.compact_chip = true;
    assert!(!popup_has_tabs(&lk));

    let segs = popup_tab_segment_bounds(10, 190, 3);
    assert_eq!(segs, vec![(10, 70), (70, 130), (130, 190)]);
    assert_eq!(popup_hit_tab(15, 100, 90, 114, &segs), Some(0));
    assert_eq!(popup_hit_tab(70, 100, 90, 114, &segs), Some(1));
    assert_eq!(popup_hit_tab(189, 113, 90, 114, &segs), Some(2));
    assert_eq!(popup_hit_tab(189, 114, 90, 114, &segs), None);
    assert_eq!(popup_hit_tab(9, 100, 90, 114, &segs), None);
}
