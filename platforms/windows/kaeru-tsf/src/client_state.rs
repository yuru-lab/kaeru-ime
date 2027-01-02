//! OS-agnostic Windows TSF client state machine, key-acceptance policy, edit-session scheduling,
//! poll reconciliation, and Named Pipe JSON wire validation.
//!
//! Kept free of Win32/COM types so every transition in `docs/models/windows-tsf-composition.md`
//! is verified directly on Linux and Windows hosts.
use kaeru_engine::{ImeKey, ImeModifiers, InputCommand, InputKeyFsm, InputModeKind, InputStateSync};
use serde::{Deserialize, Serialize};

/// Generous timeout for normal key/conversion requests.
pub const DEFAULT_IO_TIMEOUT_MS: u32 = 2200;
/// Extended timeout for `Enter` commits while composing/converting so live conversion
/// (`budget_ms <= 1600`) plus `tsf-server` mutex wait finishes cleanly.
pub const COMMIT_IO_TIMEOUT_MS: u32 = 3500;
/// Short timeout for lightweight requests (`set_surrounding_text`, `focus_in`, `poll`).
pub const FAST_IO_TIMEOUT_MS: u32 = 150;
/// Windows TSF `TF_E_SYNCHRONOUS` (`0x80040208`) returned in `phrSession` when a host refuses a
/// synchronous `ITfContext::RequestEditSession`.
pub const TF_E_SYNCHRONOUS_HR: i32 = 0x8004_0208u32 as i32;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreeditSpan {
    pub text: String,
    pub focused: bool,
    #[serde(default)]
    pub ghost: bool,
    #[serde(default)]
    pub no_underline: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreeditView {
    pub visible: bool,
    pub text: String,
    pub cursor_chars: u32,
    #[serde(default)]
    pub spans: Vec<PreeditSpan>,
    #[serde(default)]
    pub ghost_display: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LookupView {
    pub candidate_id: Option<u64>,
    pub visible: bool,
    pub page_size: u32,
    pub cursor_pos: u32,
    #[serde(default = "default_true")]
    pub cursor_visible: bool,
    #[serde(default)]
    pub compact_chip: bool,
    #[serde(default)]
    pub candidates: Vec<String>,
    #[serde(default)]
    pub annotations: Vec<String>,
    #[serde(default)]
    pub tabs: Vec<String>,
    #[serde(default)]
    pub active_tab: usize,
    #[serde(default)]
    pub phase: String,
    #[serde(default)]
    pub detail: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct IbusAction {
    #[serde(default)]
    pub context_id: String,
    #[serde(default)]
    pub composition_id: u64,
    #[serde(default)]
    pub handled: bool,
    #[serde(default)]
    pub dismiss_ui: bool,
    #[serde(default)]
    pub delete_surrounding_chars: usize,
    #[serde(default)]
    pub delete_expected_text: Option<String>,
    pub commit_id: Option<u64>,
    #[serde(default)]
    pub allow_host_text: bool,
    #[serde(default)]
    pub privacy_generation: u64,
    pub commit_text: Option<String>,
    #[serde(default)]
    pub preedit: PreeditView,
    #[serde(default)]
    pub lookup: LookupView,
    pub poll_after_ms: Option<u32>,
    pub poll_id: Option<u64>,
    #[serde(default)]
    pub state: InputStateSync,
}

/// Decision returned by `OnTestKeyDown` without performing any pipe I/O.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TestKeyDownDecision {
    pub eat_key: bool,
    pub clear_idle_context: bool,
    pub dismiss_zero_query: bool,
}

/// Resolution of a single `OnKeyDown` IPC round-trip against active client composition state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyDownOutcome {
    /// Apply the returned server action and return `consumed` to TSF.
    ApplyServerAction { action: IbusAction, consumed: bool },
    /// Apply a locally synthesized commit/cancel action to close an active non-ghost TSF
    /// composition, optionally notify `tsf-server` with a fire-and-forget `reset`, and consume
    /// the key so `Enter` never leaks a newline.
    ApplyLocalRecovery {
        action: IbusAction,
        send_reset: bool,
    },
    /// Server returned an unhandled non-commit action (e.g. Direct English ghost update/dismiss).
    HandleUnhandledServerAction(IbusAction),
    /// No server action and no active non-ghost composition recovery needed; pass key to host.
    PassThrough,
}

/// Returns `true` when `ITfContext::RequestEditSession(..., TF_ES_SYNC | TF_ES_READWRITE)`
/// did not succeed synchronously and must be retried with `TF_ES_ASYNCDONTCARE | TF_ES_READWRITE`.
///
/// In `windows` 0.58, `RequestEditSession` returns `WinResult<HRESULT>` (`phrSession`). When a
/// host refuses a synchronous lock, COM returns `Ok(TF_E_SYNCHRONOUS)` (`0x80040208`, negative as
/// `i32`), so checking only `.is_err()` silently drops the edit session.
pub fn needs_async_edit_session(request_result: Result<i32, i32>) -> bool {
    !matches!(request_result, Ok(hr) if hr >= 0)
}

/// Returns `true` when `KaeruEditSession` must commit ONLY into an existing `ITfComposition` and
/// skip insertion at the selection if `st.composition` was already taken or
/// terminated before `DoEditSession` runs.
///
/// Protects both explicit local recovery commits (`explicit_only_if_composing`) and server commits
/// scheduled against an active non-ghost composition (`has_commit_text && has_active_composition &&
/// !async_commit_queued`). When an async commit is already queued (`async_commit_queued`), a rapid
/// subsequent `Idle` literal commit (e.g. `Space` -> `"　"`) still returns `false` so it
/// inserts cleanly after the queued composition commit finishes.
pub fn commit_requires_existing_composition(
    explicit_only_if_composing: bool,
    has_commit_text: bool,
    has_active_composition: bool,
    async_commit_queued: bool,
) -> bool {
    explicit_only_if_composing
        || (has_commit_text && has_active_composition && !async_commit_queued)
}

/// Computes the updated `pending_reset` flag after attempting a fire-and-forget `reset`
/// notification (`send_fire_and_forget_if_connected`).
///
/// Arms `true` whenever `reset` could not be queued on a connected pipe (disconnected, cooldown,
/// worker queue full, or borrow contention) and preserves an already-armed `pending_reset` until a
/// synchronous `reset` flush succeeds in `OnKeyDown`.
pub fn next_pending_reset_after_notify(was_pending: bool, reset_queued: bool) -> bool {
    was_pending || !reset_queued
}

/// Computes the updated `pending_reset` flag after attempting a synchronous `reset` flush at the
/// start of `OnKeyDown`. Clears `pending_reset` ONLY when `tsf-server` returned a valid action
/// reply (`flushed_ok`); otherwise keeps it armed for retry on the next keystroke.
pub fn next_pending_reset_after_flush(flushed_ok: bool) -> bool {
    !flushed_ok
}

/// Selects the IPC timeout for `OnKeyDown`'s `ime_key_event` request.
///
/// Bare / `Shift+Enter` while composing, converting, or holding an active non-ghost composition
/// receives `COMMIT_IO_TIMEOUT_MS` so live conversion (`budget_ms <= 1600`) plus mutex queueing
/// completes cleanly instead of timing out prematurely.
pub fn key_request_timeout_ms(
    key: ImeKey,
    mods: ImeModifiers,
    mode_kind: InputModeKind,
    has_active_composition: bool,
) -> u32 {
    let is_commit_enter = key == ImeKey::Enter
        && !mods.ctrl
        && !mods.alt
        && !mods.super_or_meta
        && (has_active_composition
            || matches!(
                mode_kind,
                InputModeKind::Composing { .. } | InputModeKind::Converting
            ));
    if is_commit_enter {
        COMMIT_IO_TIMEOUT_MS
    } else {
        DEFAULT_IO_TIMEOUT_MS
    }
}

/// Direct typing belongs to the host. Tab and Escape still need a server decision.
pub fn observe_direct_key(key: ImeKey, mods: ImeModifiers) -> bool {
    !mods.is_release && !mods.ctrl && !mods.alt && !mods.super_or_meta
        && matches!(key, ImeKey::Char(_) | ImeKey::DigitSelect(_, _) | ImeKey::Space
            | ImeKey::Backspace | ImeKey::Enter | ImeKey::Left | ImeKey::Right
            | ImeKey::Up | ImeKey::Down | ImeKey::Home | ImeKey::End | ImeKey::Delete)
}

/// Pure, zero-IPC key acceptance decision for `ITfKeyEventSink::OnTestKeyDown`.
///
/// Whenever a non-ghost TSF composition is open on screen (`has_active_composition`), bare and
/// `Shift`-modified `Enter`/`Escape` MUST be eaten unconditionally — even if `mode_kind` drifted
/// to `Idle`/`ZeroQuery` or the pipe retry cooldown is active — so `OnKeyDown` always gets to
/// commit or cancel the composition instead of leaking a newline into the host application.
pub fn decide_test_key_down(
    mode_kind: InputModeKind,
    direct_mode: bool,
    has_active_composition: bool,
    has_any_composition: bool,
    can_attempt_io: bool,
    key: ImeKey,
    mods: ImeModifiers,
) -> TestKeyDownDecision {
    if has_active_composition
        && !mods.is_release
        && !mods.ctrl
        && !mods.alt
        && !mods.super_or_meta
        && matches!(key, ImeKey::Enter | ImeKey::Escape)
    {
        return TestKeyDownDecision {
            eat_key: true,
            clear_idle_context: false,
            dismiss_zero_query: false,
        };
    }

    let cmd = InputKeyFsm::decide(mode_kind, key, mods, direct_mode, false, true);
    match cmd {
        InputCommand::PassThrough { clear_idle_context } => {
            let want_direct_english = direct_mode
                && ((has_any_composition && (mods.ctrl || mods.alt || mods.super_or_meta))
                    || (!mods.ctrl
                        && !mods.alt
                        && !mods.super_or_meta
                        && matches!(key, ImeKey::Tab | ImeKey::Escape)));
            if want_direct_english {
                return TestKeyDownDecision {
                    eat_key: can_attempt_io,
                    clear_idle_context: false,
                    dismiss_zero_query: false,
                };
            }
            TestKeyDownDecision {
                eat_key: false,
                clear_idle_context,
                dismiss_zero_query: false,
            }
        }
        InputCommand::ZeroQueryDismiss {
            pass_through: true,
            clear_idle_context,
        } => TestKeyDownDecision {
            eat_key: false,
            clear_idle_context,
            dismiss_zero_query: true,
        },
        _ => TestKeyDownDecision {
            eat_key: can_attempt_io,
            clear_idle_context: false,
            dismiss_zero_query: false,
        },
    }
}

/// Resolves the `OnKeyDown` IPC response against active composition state.
///
/// If a non-ghost composition is active and bare/`Shift+Enter` or `Escape` receives `None`
/// (timeout/disconnect/cooldown/rejected envelope) or a desynced `!handled && commit_text.is_none()`
/// response, synthesizes a local commit (`Enter`) or cancel (`Escape`) so the composition closes
/// cleanly and `Enter` never leaks a newline.
pub fn resolve_key_down_outcome(
    key: ImeKey,
    mods: ImeModifiers,
    has_active_composition: bool,
    last_preedit: &str,
    context_id: &str,
    direct_mode: bool,
    response: Option<IbusAction>,
) -> KeyDownOutcome {
    if let Some(action) = response {
        if action.handled {
            return KeyDownOutcome::ApplyServerAction {
                action,
                consumed: true,
            };
        }
        if action.commit_text.is_some() {
            return KeyDownOutcome::ApplyServerAction {
                action,
                consumed: false,
            };
        }
        if let Some(recovery) = synthesize_local_recovery(
            key,
            mods,
            has_active_composition,
            last_preedit,
            context_id,
            direct_mode,
        ) {
            return recovery;
        }
        return KeyDownOutcome::HandleUnhandledServerAction(action);
    }

    if let Some(recovery) = synthesize_local_recovery(
        key,
        mods,
        has_active_composition,
        last_preedit,
        context_id,
        direct_mode,
    ) {
        return recovery;
    }

    KeyDownOutcome::PassThrough
}

fn synthesize_local_recovery(
    key: ImeKey,
    mods: ImeModifiers,
    has_active_composition: bool,
    last_preedit: &str,
    context_id: &str,
    direct_mode: bool,
) -> Option<KeyDownOutcome> {
    if !has_active_composition || mods.is_release || mods.ctrl || mods.alt || mods.super_or_meta {
        return None;
    }
    let commit_text = match key {
        ImeKey::Enter => Some(last_preedit.to_string()),
        ImeKey::Escape => None,
        _ => return None,
    };
    Some(KeyDownOutcome::ApplyLocalRecovery {
        action: IbusAction {
            context_id: context_id.to_string(),
            composition_id: 0,
            handled: true,
            dismiss_ui: true,
            delete_surrounding_chars: 0,
            delete_expected_text: None,
            commit_id: None,
            allow_host_text: false,
            privacy_generation: 0,
            commit_text,
            preedit: PreeditView::default(),
            lookup: LookupView::default(),
            poll_after_ms: None,
            poll_id: None,
            state: InputStateSync {
                mode: InputModeKind::Idle,
                direct_mode,
            },
        },
        send_reset: true,
    })
}

#[cfg(any(windows, test))]
impl IbusAction {
    pub(crate) fn can_recover_preedit(&self, cached_generation: u64, reply: Option<&Self>) -> bool {
        cached_generation != 0
            && self.privacy_generation == cached_generation
            && reply.is_some_and(|action| action.privacy_generation == cached_generation)
    }

    /// The wire counts Unicode scalars, while TSF range endpoints use UTF-16 units.
    pub(crate) fn replacement_guard(&self) -> Option<Vec<u16>> {
        let expected = self.delete_expected_text.as_deref()?;
        if !(1..=256).contains(&self.delete_surrounding_chars)
            || expected.chars().count() != self.delete_surrounding_chars
            || self.commit_text.as_deref()?.is_empty()
        {
            return None;
        }
        Some(expected.encode_utf16().collect())
    }
}

#[cfg(any(windows, test))]
impl LookupView {
    pub(crate) fn accepts_pointer(&self, painted_at: Option<i32>, event_at: i32) -> bool {
        self.visible && painted_at.is_some_and(|tick| event_at.wrapping_sub(tick) > 0)
    }

    pub(crate) fn accepts_click(
        &self,
        row: usize,
        painted_at: Option<i32>,
        clicked_at: i32,
    ) -> bool {
        let size = (self.page_size as usize).clamp(1, 8);
        let start = self.cursor_pos as usize / size * size;
        self.accepts_pointer(painted_at, clicked_at)
            && row < size
            && start + row < self.candidates.len()
    }
}

#[cfg(any(windows, test))]
pub(crate) enum FocusEvent {
    Profile(bool),
    Thread(bool),
}

/// Separate from edit generations so losing foreground cannot discard a queued commit.
#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct UiFocus {
    profile: bool,
    thread: bool,
    serial: u64,
}

#[cfg(any(windows, test))]
impl UiFocus {
    pub fn active(self) -> bool {
        self.profile && self.thread
    }

    pub fn accepts(self, snapshot: Self) -> bool {
        self.active() && self == snapshot
    }

    pub fn update(&mut self, event: FocusEvent) -> bool {
        let was_active = self.active();
        match event {
            FocusEvent::Profile(active) => self.profile = active,
            FocusEvent::Thread(focused) => self.thread = focused,
        }
        let lost = was_active && !self.active();
        if lost {
            self.serial = self.serial.wrapping_add(1);
        }
        lost
    }
}

/// A context can be pushed back onto the stack while its old edit session is queued.
#[cfg(any(windows, test))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct EditGeneration {
    context: u64,
    render: u64,
}

#[cfg(any(windows, test))]
impl EditGeneration {
    pub fn change_context(&mut self) {
        self.context = self.context.wrapping_add(1);
    }

    pub fn next_render(&mut self) -> Self {
        self.render = self.render.wrapping_add(1);
        *self
    }

    pub fn allows(self, current: Self, target_allowed: bool, commit: bool) -> bool {
        target_allowed
            && self.context == current.context
            && (commit || self.render == current.render)
    }
}

#[cfg(any(windows, test))]
pub(crate) struct PendingEdit {
    pub action: IbusAction,
    pub generation: EditGeneration,
    pub poll_focus: Option<UiFocus>,
    pub only_if_composing: bool,
}

#[cfg(any(windows, test))]
impl PendingEdit {
    pub fn can_render(&self, focus: UiFocus) -> bool {
        self.poll_focus.is_none_or(|queued| focus.accepts(queued))
    }
}

#[cfg(any(windows, test))]
#[derive(Default)]
pub(crate) struct EditQueue {
    owner: Option<EditGeneration>,
    writes: std::collections::VecDeque<PendingEdit>,
}

#[cfg(any(windows, test))]
impl EditQueue {
    /// A dismissible prediction must never supersede typed input awaiting the write lock.
    pub fn begin_render(&self, generation: &mut EditGeneration, poll: Option<&IbusAction>) -> bool {
        if self.owner.is_some()
            && poll.is_some_and(|a| a.commit_text.is_none() && a.delete_surrounding_chars == 0)
        {
            return false;
        }
        generation.next_render();
        true
    }

    pub fn has_commit(&self) -> bool {
        self.writes.iter().any(|e| e.action.commit_text.is_some())
    }

    /// Only the owner requests a write lock. A second sync request could overtake it.
    pub fn enqueue(&mut self, edit: PendingEdit) -> bool {
        let request = self.owner.is_none();
        self.owner.get_or_insert(edit.generation);
        if self.writes.back().is_some_and(|e| {
            e.action.commit_text.is_none() && e.action.delete_surrounding_chars == 0
        }) {
            self.writes.pop_back();
        }
        self.writes.push_back(edit);
        request
    }

    pub fn take(&mut self, owner: EditGeneration) -> Option<PendingEdit> {
        if self.owner != Some(owner) {
            return None;
        }
        let edit = self.writes.pop_front();
        if edit.is_none() {
            self.owner = None;
        }
        edit
    }

    pub fn abandon(&mut self, owner: EditGeneration) -> bool {
        if self.owner != Some(owner) {
            return false;
        }
        *self = Self::default();
        true
    }
}

/// Queued WM_TIMER messages can outlive KillTimer. Only consume the matching registration.
#[cfg(any(windows, test))]
pub(crate) fn take_poll(
    timer: &mut Option<(usize, Option<u64>)>,
    message_id: usize,
) -> Option<Option<u64>> {
    if timer.as_ref()?.0 != message_id {
        return None;
    }
    Some(timer.take()?.1)
}

/// Reconciles cached `mode_kind` after a pipe command (`poll`, langbar, popup) or unhandled reply.
///
/// A `!action.handled` response never downgrades `mode_kind` to `Idle`/`ZeroQuery` while a
/// non-ghost TSF composition is still open on screen.
pub fn reconcile_poll_action(
    current_mode: InputModeKind,
    has_active_composition: bool,
    action: &IbusAction,
) -> InputModeKind {
    if action.handled {
        return action.state.mode;
    }
    if has_active_composition
        && matches!(
            action.state.mode,
            InputModeKind::Idle | InputModeKind::ZeroQuery { .. }
        )
    {
        return current_mode;
    }
    action.state.mode
}

/// Parses a JSON line from `tsf-server` into an `IbusAction`, explicitly rejecting non-action
/// server envelopes (`{"type":"error",...}`, `{"type":"surrounding_ok"}`, `{"type":"shutdown"}`)
/// and malformed objects lacking a boolean `"handled"` field.
pub fn parse_action_response(line: &str) -> Result<IbusAction, String> {
    let val: serde_json::Value = serde_json::from_str(line).map_err(|e| {
        format!("parse tsf-server JSON failed ({e}); expected an IbusAction object")
    })?;
    let Some(obj) = val.as_object() else {
        return Err(format!(
            "tsf-server returned non-object JSON ({val}); expected an IbusAction object"
        ));
    };
    if let Some(msg_type) = obj.get("type").and_then(|v| v.as_str()) {
        return Err(format!(
            "tsf-server returned non-action envelope type={msg_type:?}; expected an IbusAction object"
        ));
    }
    if !obj.get("handled").is_some_and(|v| v.is_boolean()) {
        return Err(
            "tsf-server response is missing required boolean field `handled`; expected an IbusAction object"
                .to_string(),
        );
    }
    serde_json::from_value::<IbusAction>(val)
        .map_err(|e| format!("deserialize tsf-server IbusAction failed: {e}"))
}

/// Returns `true` if `line` is a server shutdown envelope (`{"type":"shutdown"}`).
pub fn is_shutdown_envelope(line: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(line)
        .ok()
        .and_then(|v| v.get("type").and_then(|t| t.as_str()).map(str::to_owned))
        .is_some_and(|t| t == "shutdown")
}

/// Returns `true` if `line` is a valid non-error acknowledgement for `set_surrounding_text`.
pub fn is_ack_response(line: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(line)
        .ok()
        .and_then(|v| v.get("type").and_then(|t| t.as_str()).map(str::to_owned))
        .is_some_and(|t| t == "surrounding_ok")
}

// Pure OS-agnostic popup UI helpers shared between `popup.rs` (Windows) and Linux unit tests.

/// Parses a Windows DWM `AccentColor` registry DWORD (`0xAABBGGRR`) into `(r, g, b)`.
/// Returns `None` if the color is fully transparent (`alpha == 0`).
pub fn parse_dwm_accent_colorref(dword: u32) -> Option<(u8, u8, u8)> {
    let alpha = (dword >> 24) & 0xFF;
    if alpha == 0 {
        return None;
    }
    let r = (dword & 0xFF) as u8;
    let g = ((dword >> 8) & 0xFF) as u8;
    let b = ((dword >> 16) & 0xFF) as u8;
    Some((r, g, b))
}

/// Returns `true` when an accent fill color is bright enough that dark charcoal text yields
/// higher contrast than white text (WCAG perceived luminance threshold).
pub fn accent_uses_dark_text(r: u8, g: u8, b: u8) -> bool {
    // Rec. 709 integer luminance scaled by 1000: threshold ~165/255 (~0.65)
    let lum = 213u32 * u32::from(r) + 715u32 * u32::from(g) + 72u32 * u32::from(b);
    lum >= 165_000
}

/// Footer is shown ONLY when the candidate list spans more than one page.
pub fn popup_has_footer(total_candidates: usize, page_size: usize) -> bool {
    let ps = page_size.max(1);
    total_candidates > ps
}

/// Subtle inset row divider is drawn below `row` ONLY when another row follows AND neither
/// `row` nor `row + 1` is selected or hovered (matching macOS Sequoia candidate window).
pub fn popup_draw_row_divider(
    row: usize,
    visible_count: usize,
    selected_row: Option<usize>,
    hovered_row: Option<usize>,
) -> bool {
    if row + 1 >= visible_count {
        return false;
    }
    let touched = |idx: usize| selected_row == Some(idx) || hovered_row == Some(idx);
    !touched(row) && !touched(row + 1)
}

/// Category tab bar is shown ONLY for non-chip popups with more than one tab.
pub fn popup_has_tabs(lookup: &LookupView) -> bool {
    !lookup.compact_chip && lookup.tabs.len() > 1
}

/// Partitions a horizontal tab strip `[left, right]` evenly into `count` segment ranges.
pub fn popup_tab_segment_bounds(left: i32, right: i32, count: usize) -> Vec<(i32, i32)> {
    if count == 0 || right <= left {
        return Vec::new();
    }
    let total_w = right - left;
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let seg_l = left + (total_w * i as i32) / count as i32;
        let seg_r = if i + 1 == count {
            right
        } else {
            left + (total_w * (i + 1) as i32) / count as i32
        };
        out.push((seg_l, seg_r));
    }
    out
}

/// Returns the 0-based tab index hit by `(x, y)` inside `[top, bottom)` and `segments`.
pub fn popup_hit_tab(
    x: i32,
    y: i32,
    top: i32,
    bottom: i32,
    segments: &[(i32, i32)],
) -> Option<usize> {
    if y < top || y >= bottom {
        return None;
    }
    segments.iter().position(|&(l, r)| x >= l && x < r)
}

#[cfg(test)]
#[path = "client_state_test.rs"]
mod client_state_test;
