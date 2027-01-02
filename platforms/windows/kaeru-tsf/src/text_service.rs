//! Core Windows TSF COM Text Service (`KaeruTextService`) + `ITfEditSession` implementation.
//!
//! - Uses `kaeru_engine::InputKeyFsm::decide` locally inside `OnTestKeyDown` for zero-IPC
//!   key acceptance decisions.
//! - Talks to `kaeru-ime.exe tsf-server` over `\\.\pipe\kaeru-ime-v2` on `OnKeyDown` / `OnSetFocus` / `WM_TIMER`.
//! - Applies inline `preedit` & `commit_text` via `ITfContextComposition` + `ITfRange`.
use crate::client_state::{
    commit_requires_existing_composition, decide_test_key_down, key_request_timeout_ms,
    needs_async_edit_session, EditQueue, PendingEdit, next_pending_reset_after_flush,
    next_pending_reset_after_notify, observe_direct_key, reconcile_poll_action,
    resolve_key_down_outcome, EditGeneration, KeyDownOutcome, DEFAULT_IO_TIMEOUT_MS,
    FocusEvent, UiFocus, FAST_IO_TIMEOUT_MS,
};
use crate::display_attr::{
    enum_display_attributes, get_display_attribute_info, DisplayAttrAtoms,
};
use crate::keys::translate_win32_key;
use crate::langbar::{launch_kaeru_settings, KaeruLangBarButton, LangBarStateHandle};
use crate::pipe_client::{IbusAction, PipeClient};
use crate::popup::CandidatePopup;
use crate::registration::{CLSID_KAERU_TSF, GUID_KAERU_PROFILE};
use kaeru_engine::{ImeKey, ImeModifiers, InputModeKind};
use serde_json::json;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use windows::core::{implement, BSTR, GUID, IUnknown, Interface, Result as WinResult, VARIANT};
use windows::Win32::Foundation::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, HWND, LPARAM, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::GetFocus;
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetGUIThreadInfo, GetWindowLongW, SendMessageW, GUITHREADINFO, GWL_STYLE,
};

use windows::Win32::UI::TextServices::{
    GUID_COMPARTMENT_EMPTYCONTEXT, GUID_COMPARTMENT_KEYBOARD_DISABLED,
    GUID_COMPARTMENT_KEYBOARD_OPENCLOSE, GUID_PROP_INPUTSCOPE, IEnumTfDisplayAttributeInfo,
    ITfActiveLanguageProfileNotifySink, ITfActiveLanguageProfileNotifySink_Impl,
    ITfCompartmentMgr, ITfComposition, ITfCompositionSink, ITfCompositionSink_Impl, ITfContext,
    ITfContextComposition, ITfDisplayAttributeInfo, ITfDisplayAttributeProvider,
    ITfDisplayAttributeProvider_Impl, ITfDocumentMgr, ITfEditRecord, ITfEditSession,
    ITfEditSession_Impl, ITfFnConfigure, ITfFnConfigure_Impl, ITfFunctionProvider,
    ITfFunctionProvider_Impl, ITfFunction_Impl, ITfInputScope, ITfRange,
    ITfKeyEventSink, ITfKeyEventSink_Impl, ITfKeystrokeMgr, ITfLangBarItem, ITfLangBarItemMgr,
    ITfSource, ITfTextEditSink, ITfTextEditSink_Impl, ITfTextInputProcessor,
    ITfTextInputProcessorEx, ITfTextInputProcessorEx_Impl, ITfTextInputProcessor_Impl,
    ITfThreadFocusSink, ITfThreadFocusSink_Impl,
    ITfThreadMgr, ITfThreadMgrEventSink, ITfThreadMgrEventSink_Impl, InputScope, IS_PASSWORD,
    IS_PRIVATE, IS_NUMERIC_PASSWORD, IS_NUMERIC_PIN, IS_ALPHANUMERIC_PIN, IS_ALPHANUMERIC_PIN_SET,
    TF_AE_NONE, TF_ANCHOR_END, TF_ANCHOR_START, TF_DEFAULT_SELECTION,
    TF_ES_ASYNCDONTCARE, TF_ES_READ, TF_ES_READWRITE, TF_ES_SYNC,
    TF_INVALID_COOKIE, TF_SELECTION, TF_SELECTIONSTYLE, TF_ST_CORRECTION,
};

const TF_TMAE_NOACTIVATETIP: u32 = 0x0000_0001;
const TF_TMAE_SECUREMODE: u32 = 0x0000_0002;
const TF_TMAE_UIELEMENTENABLEDONLY: u32 = 0x0000_0004;
const TF_TMAE_COMLESS: u32 = 0x0000_0008;

/// Sanitizes surrounding text read from Windows apps (`\r\n`, `\r`, `\t`, NUL, U+FFFC, etc.)
/// so `validate_request` never rejects a conversion due to raw Windows control characters.
fn sanitize_surrounding_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_cr = false;
    for ch in raw.chars() {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FieldScope {
    Normal,
    Private,
    Sensitive,
}

impl FieldScope {
    fn command(self, id: &str) -> String {
        json!({"type":"set_content_type","context_id":id,"purpose":0,
            "hints": if self == Self::Private { 1 << 11 } else { 0 }})
        .to_string()
    }

    fn classify(scopes: &[InputScope]) -> Self {
        if scopes.iter().any(|s| {
            matches!(
                *s,
                IS_PASSWORD
                    | IS_NUMERIC_PASSWORD
                    | IS_NUMERIC_PIN
                    | IS_ALPHANUMERIC_PIN
                    | IS_ALPHANUMERIC_PIN_SET
            )
        }) {
            Self::Sensitive
        } else if scopes.contains(&IS_PRIVATE) {
            Self::Private
        } else {
            Self::Normal
        }
    }
}

// Keep the successful registrations together, including during a failed activation.
struct ThreadSinks {
    source: ITfSource,
    cookies: Vec<u32>,
    keys: Option<(ITfKeystrokeMgr, u32)>,
}

impl Drop for ThreadSinks {
    fn drop(&mut self) {
        if let Some((mgr, tid)) = self.keys.take() {
            unsafe {
                let _ = mgr.UnadviseKeyEventSink(tid);
            }
        }
        for cookie in self.cookies.drain(..).rev() {
            unsafe {
                let _ = self.source.UnadviseSink(cookie);
            }
        }
    }
}

// Focus notifications can re-enter while a host or popup call has borrowed InnerState.
#[derive(Default)]
struct CandidateUi {
    focus: Cell<UiFocus>,
    popup: RefCell<Option<CandidatePopup>>,
    english_reply: RefCell<Option<std::sync::mpsc::Receiver<Option<IbusAction>>>>,
}

impl CandidateUi {
    fn update_focus(&self, event: FocusEvent) {
        let mut focus = self.focus.get();
        let lost = focus.update(event);
        self.focus.set(focus);
        if lost {
            self.dismiss();
        }
    }

    fn await_english(&self, reply: std::sync::mpsc::Receiver<Option<IbusAction>>) {
        self.english_reply.replace(Some(reply));
        if let Some(popup) = self.popup.borrow().as_ref() {
            popup.set_poll_timer(Some(15), None);
        }
    }

    fn dismiss(&self) {
        self.english_reply.take();
        if let Some(popup) = self.popup.borrow().as_ref() {
            popup.cancel_poll();
            popup.hide();
        }
    }
}

struct InnerState {
    thread_mgr: Option<ITfThreadMgr>,
    client_id: u32,
    active_context: Option<ITfContext>,
    generation: EditGeneration,
    composition: Option<ITfComposition>,
    context_id: String,
    /// Held behind its own `Rc<RefCell<...>>` so background IPC waits NEVER hold an `InnerState` borrow!
    pipe: Rc<RefCell<PipeClient>>,
    ui: Rc<CandidateUi>,
    langbar_item: Option<ITfLangBarItem>,
    langbar_handle: Option<Rc<RefCell<LangBarStateHandle>>>,
    display_atoms: DisplayAttrAtoms,
    /// Cached mode state for zero-IPC `<1µs` `OnTestKeyDown` decisions via `InputKeyFsm`
    mode_kind: InputModeKind,
    direct_mode: bool,
    secure_mode: bool,
    scope: FieldScope,
    block_host_text: bool,
    ui_element_only: bool,
    pending_focus_in: bool,
    pending_reset: bool,
    pending_clear_idle_context: bool,
    edits: EditQueue,
    last_preedit: String,
    preedit_generation: u64,
    last_cursor_chars: u32,
    last_anchor: Option<RECT>,
    pure_ghost_composition: bool,
    text_edit_sink_cookie: u32,
    text_edit_sink_context: Option<ITfContext>,
    internal_edit_depth: u32,
    last_internal_edit_at: Option<std::time::Instant>,
}

impl Default for InnerState {
    fn default() -> Self {
        let pid = unsafe { GetCurrentProcessId() };
        let tid = unsafe { GetCurrentThreadId() };
        Self {
            thread_mgr: None,
            client_id: 0,
            active_context: None,
            generation: EditGeneration::default(),
            composition: None,
            context_id: format!("win-{pid}-{tid}"),
            pipe: Rc::new(RefCell::new(PipeClient::default())),
            ui: Rc::default(),
            langbar_item: None,
            langbar_handle: None,
            display_atoms: DisplayAttrAtoms::default(),
            mode_kind: InputModeKind::Idle,
            direct_mode: false,
            secure_mode: false,
            scope: FieldScope::Sensitive,
            block_host_text: false,
            ui_element_only: false,
            pending_focus_in: false,
            pending_reset: false,
            pending_clear_idle_context: false,
            edits: EditQueue::default(),
            last_preedit: String::new(),
            preedit_generation: 0,
            last_cursor_chars: 0,
            last_anchor: None,
            pure_ghost_composition: false,
            text_edit_sink_cookie: TF_INVALID_COOKIE,
            text_edit_sink_context: None,
            internal_edit_depth: 0,
            last_internal_edit_at: None,
        }
    }
}

#[derive(PartialEq)]
enum ActionSource {
    Input,
    Poll,
    LocalRecovery,
}

#[derive(Clone, Copy)]
struct UiTarget {
    focus: UiFocus,
    generation: EditGeneration,
}

impl InnerState {
    fn accepts_ui(&self, target: UiTarget) -> bool {
        self.ui.focus.get().accepts(target.focus)
            && self.generation == target.generation
            && self.active_context.is_some()
            && !self.secure_mode
            && self.scope != FieldScope::Sensitive
    }

    fn accepts(&self, ctx: &ITfContext, queued: EditGeneration, commit: bool) -> bool {
        queued.allows(
            self.generation,
            self.active_context.as_ref() == Some(ctx)
                && !self.secure_mode
                && self.scope != FieldScope::Sensitive,
            commit,
        )
    }

    fn replace_context(&mut self, next: Option<&ITfContext>) {
        self.generation.change_context();
        self.ui.dismiss();
        if self.active_context.is_some() && !self.secure_mode {
            let sent = self.pipe.try_borrow_mut().is_ok_and(|mut pipe| {
                pipe.send_fire_and_forget_if_connected(
                    &json!({"type": "focus_out", "context_id": self.context_id}).to_string(),
                )
            });
            self.pending_reset = next_pending_reset_after_notify(self.pending_reset, sent);
        }
        self.active_context = next.cloned();
        self.pending_focus_in = next.is_some() && !self.secure_mode;
        self.composition = None;
        self.pure_ghost_composition = false;
        self.edits = EditQueue::default();
        self.last_preedit.clear();
        self.last_cursor_chars = 0;
        self.last_anchor = None;
        self.mode_kind = InputModeKind::Idle;
        self.pending_clear_idle_context = false;
    }
}

/// RAII guard marking an in-flight Kaeru TSF edit session so `ITfTextEditSink::OnEndEdit`
/// ignores selection changes caused by our own commits/preedit updates.
struct InternalEditGuard {
    inner: Rc<RefCell<InnerState>>,
}

impl InternalEditGuard {
    fn new(inner: &Rc<RefCell<InnerState>>) -> Self {
        if let Ok(mut st) = inner.try_borrow_mut() {
            st.internal_edit_depth = st.internal_edit_depth.saturating_add(1);
        }
        Self {
            inner: Rc::clone(inner),
        }
    }
}

impl Drop for InternalEditGuard {
    fn drop(&mut self) {
        if let Ok(mut st) = self.inner.try_borrow_mut() {
            st.internal_edit_depth = st.internal_edit_depth.saturating_sub(1);
            st.last_internal_edit_at = Some(std::time::Instant::now());
        }
    }
}

#[implement(
    ITfTextInputProcessor,
    ITfTextInputProcessorEx,
    ITfThreadMgrEventSink,
    ITfThreadFocusSink,
    ITfActiveLanguageProfileNotifySink,
    ITfTextEditSink,
    ITfKeyEventSink,
    ITfCompositionSink,
    ITfFunctionProvider,
    ITfFnConfigure,
    ITfDisplayAttributeProvider
)]
pub struct KaeruTextService {
    thread_sinks: Cell<Option<ThreadSinks>>,
    ui: Rc<CandidateUi>,
    inner: Rc<RefCell<InnerState>>,
    _dll_guard: crate::DllObjectGuard,
}

impl Default for KaeruTextService {
    fn default() -> Self {
        Self::new()
    }
}

impl KaeruTextService {
    pub fn new() -> Self {
        let state = InnerState::default();
        Self {
            thread_sinks: Cell::default(),
            ui: Rc::clone(&state.ui),
            inner: Rc::new(RefCell::new(state)),
            _dll_guard: crate::DllObjectGuard::new(),
        }
    }

    /// Lazily creates the native Win32 candidate popup ONLY when candidates or a poll timer are
    /// actually needed (and NEVER inside `Activate` or under `TF_TMAE_UIELEMENTENABLEDONLY` /
    /// `TF_TMAE_SECUREMODE`), preventing Win32 HWND creation inside `StartMenuExperienceHost` /
    /// `SearchHost` on Win-key focus transitions.
    fn ensure_popup(
        inner: &Rc<RefCell<InnerState>>,
        comp_sink: &ITfCompositionSink,
        target: UiTarget,
    ) {
        let should_create = inner.try_borrow().is_ok_and(|st| {
            st.accepts_ui(target) && st.ui.popup.borrow().is_none() && !st.ui_element_only
        });
        if !should_create {
            return;
        }
        let inner_poll = Rc::clone(inner);
        let sink_poll = comp_sink.clone();
        let inner_click = Rc::clone(inner);
        let sink_click = comp_sink.clone();
        let inner_page = Rc::clone(inner);
        let sink_page = comp_sink.clone();

        let popup = CandidatePopup::create(
            Box::new(move |poll_id| {
                let cid = inner_poll
                    .try_borrow()
                    .map(|s| s.context_id.clone())
                    .unwrap_or_default();
                let mut request = json!({"type": "poll", "context_id": cid});
                if let Some(id) = poll_id {
                    request["poll_id"] = json!(id);
                }
                Self::dispatch_pipe_cmd(&inner_poll, &sink_poll, request);
            }),
            Box::new(move |idx, candidate_id| {
                let cid = inner_click
                    .try_borrow()
                    .map(|s| s.context_id.clone())
                    .unwrap_or_default();
                let mut request =
                    json!({"type": "candidate_clicked", "context_id": cid, "index": idx});
                if let Some(id) = candidate_id {
                    request["candidate_id"] = json!(id);
                }
                Self::dispatch_pipe_cmd(&inner_click, &sink_click, request);
            }),
            Box::new(move |delta| {
                let cid = inner_page
                    .try_borrow()
                    .map(|s| s.context_id.clone())
                    .unwrap_or_default();
                let ty = if delta > 0 { "page_down" } else { "page_up" };
                Self::dispatch_pipe_cmd(
                    &inner_page,
                    &sink_page,
                    json!({"type": ty, "context_id": cid}),
                );
            }),
            Box::new({
                let inner_tab = Rc::clone(&inner);
                let sink_tab = Rc::clone(&sink);
                move |tab_idx, candidate_id| {
                    let cid = inner_tab
                        .try_borrow()
                        .map(|s| s.context_id.clone())
                        .unwrap_or_default();
                    let mut request =
                        json!({"type": "tab_selected", "context_id": cid, "tab_index": tab_idx});
                    if let Some(id) = candidate_id {
                        request["candidate_id"] = json!(id);
                    }
                    Self::dispatch_pipe_cmd(&inner_tab, &sink_tab, request);
                }
            }),
        );
        if let Ok(st) = inner.try_borrow() {
            if st.accepts_ui(target) && st.ui.popup.borrow().is_none() {
                st.ui.popup.replace(popup);
            }
        }
    }

    fn compartment_bool(mgr: &ITfCompartmentMgr, guid: &GUID) -> bool {
        unsafe {
            let Ok(comp) = mgr.GetCompartment(guid) else {
                return false;
            };
            let Ok(val) = comp.GetValue() else {
                return false;
            };
            i32::try_from(&val).unwrap_or(0) != 0
        }
    }

    /// Detects classic Win32 `Edit` / `RichEdit` password controls (`ES_PASSWORD` or
    /// `EM_GETPASSWORDCHAR != 0`) in `<1µs` without touching the IPC pipe.
    fn is_focused_win32_password_edit() -> bool {
        unsafe {
            let hwnd = GetFocus();
            if hwnd.0.is_null() {
                return false;
            }
            let mut cls = [0u16; 64];
            let len = GetClassNameW(hwnd, &mut cls);
            if len <= 0 {
                return false;
            }
            let name = String::from_utf16_lossy(&cls[..len as usize]);
            let lower = name.to_ascii_lowercase();
            // `0x0020` (`ES_PASSWORD`) only means password on Edit / RichEdit window classes.
            if lower == "edit" || lower.contains("richedit") {
                const ES_PASSWORD: u32 = 0x0020;
                const EM_GETPASSWORDCHAR: u32 = 0x00D2;
                let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
                if (style & ES_PASSWORD) != 0 {
                    return true;
                }
                if SendMessageW(hwnd, EM_GETPASSWORDCHAR, WPARAM(0), LPARAM(0)).0 != 0 {
                    return true;
                }
            }
            false
        }
    }

    fn query_scope(context: &ITfContext, client_id: u32) -> FieldScope {
        if client_id == 0 || Self::is_focused_win32_password_edit() {
            return FieldScope::Sensitive;
        }
        let scope = Rc::new(Cell::new(FieldScope::Sensitive));
        let reader: ITfEditSession = ReadInputScopeSession {
            context: context.clone(),
            out: Rc::clone(&scope),
            _dll_guard: crate::DllObjectGuard::new(),
        }
        .into();
        let result =
            unsafe { context.RequestEditSession(client_id, &reader, TF_ES_SYNC | TF_ES_READ) };
        if result.is_ok_and(|hr| hr.is_ok()) {
            scope.get()
        } else {
            FieldScope::Sensitive
        }
    }

    fn refresh_scope(inner: &Rc<RefCell<InnerState>>, context: &ITfContext) -> Option<FieldScope> {
        let (generation, client_id, tm) = {
            let st = inner.try_borrow().ok()?;
            if st.secure_mode || st.active_context.as_ref() != Some(context) {
                return None;
            }
            (st.generation, st.client_id, st.thread_mgr.clone())
        };
        let scope = if Self::is_context_disabled(tm.as_ref(), Some(context)) {
            FieldScope::Sensitive
        } else {
            Self::query_scope(context, client_id)
        };
        let mut st = inner.try_borrow_mut().ok()?;
        if st.generation != generation || st.active_context.as_ref() != Some(context) {
            return None;
        }
        st.block_host_text |= scope != FieldScope::Normal;
        if st.scope != scope {
            st.replace_context(Some(context));
            st.scope = scope;
        }
        (scope != FieldScope::Sensitive).then_some(scope)
    }

    fn is_context_disabled(thread_mgr: Option<&ITfThreadMgr>, context: Option<&ITfContext>) -> bool {
        if Self::is_focused_win32_password_edit() {
            return true;
        }
        if let Some(ctx) = context {
            if let Ok(mgr) = ctx.cast::<ITfCompartmentMgr>() {
                if Self::compartment_bool(&mgr, &GUID_COMPARTMENT_KEYBOARD_DISABLED)
                    || Self::compartment_bool(&mgr, &GUID_COMPARTMENT_EMPTYCONTEXT)
                {
                    return true;
                }
            }
        }
        if let Some(tm) = thread_mgr {
            if let Ok(mgr) = tm.cast::<ITfCompartmentMgr>() {
                if Self::compartment_bool(&mgr, &GUID_COMPARTMENT_KEYBOARD_DISABLED)
                    || Self::compartment_bool(&mgr, &GUID_COMPARTMENT_EMPTYCONTEXT)
                {
                    return true;
                }
            }
        }
        false
    }

    fn sync_openclose_compartment(inner: &RefCell<InnerState>, target: UiTarget) {
        let Ok(st) = inner.try_borrow() else { return };
        if !st.accepts_ui(target) {
            return;
        }
        let Some(tm) = st.thread_mgr.clone() else {
            return;
        };
        let tid = st.client_id;
        let open = !st.direct_mode;
        drop(st);
        if let Ok(mgr) = tm.cast::<ITfCompartmentMgr>() {
            unsafe {
                if let Ok(comp) = mgr.GetCompartment(&GUID_COMPARTMENT_KEYBOARD_OPENCLOSE) {
                    // The host can change profile or focus during the compartment lookup.
                    if inner.try_borrow().is_ok_and(|st| st.accepts_ui(target)) {
                        let _ = comp.SetValue(tid, &VARIANT::from(i32::from(open)));
                    }
                }
            }
        }
    }

    fn request_readwrite_edit_session(
        context: &ITfContext,
        client_id: u32,
        session: &ITfEditSession,
    ) {
        unsafe {
            let sync_res = context
                .RequestEditSession(client_id, session, TF_ES_SYNC | TF_ES_READWRITE)
                .map(|hr| hr.0)
                .map_err(|e| e.code().0);
            if needs_async_edit_session(sync_res) {
                let _ = context.RequestEditSession(
                    client_id,
                    session,
                    TF_ES_ASYNCDONTCARE | TF_ES_READWRITE,
                );
            }
        }
    }

    fn clear_pure_ghost_composition(
        inner: &Rc<RefCell<InnerState>>,
        context: &ITfContext,
        client_id: u32,
    ) {
        let _edit_guard = InternalEditGuard::new(inner);
        let session: ITfEditSession = ClearGhostEditSession {
            inner: Rc::clone(inner),
            context: context.clone(),
            _dll_guard: crate::DllObjectGuard::new(),
        }
        .into();
        Self::request_readwrite_edit_session(context, client_id, &session);
    }

    fn apply_action_with_context(
        inner: &Rc<RefCell<InnerState>>,
        comp_sink: &ITfCompositionSink,
        context: &ITfContext,
        action: &IbusAction,
        focus: UiFocus,
        source: ActionSource,
    ) {
        let (
            client_id,
            langbar_handle,
            direct_mode,
            has_active_comp_at_schedule,
            was_async_commit_queued,
            render,
            generation,
        ) = {
            let Ok(mut st) = inner.try_borrow_mut() else {
                return;
            };
            if st.active_context.as_ref() != Some(context)
                || st.secure_mode
                || st.scope == FieldScope::Sensitive
            {
                return;
            }
            // Single source of truth: accept authoritative `InputStateSync` directly from the
            // shared core bridge (zero client-side mode guessing or Linux/Windows drift!).
            st.mode_kind = action.state.mode;
            st.direct_mode = action.state.direct_mode;
            st.ui.english_reply.take();
            let st = &mut *st;
            let poll = (source == ActionSource::Poll).then_some(action);
            let render = st.edits.begin_render(&mut st.generation, poll);
            (
                st.client_id,
                st.langbar_handle.clone(),
                st.direct_mode,
                st.composition.is_some() && !st.pure_ghost_composition,
                st.edits.has_commit(),
                render,
                st.generation,
            )
        };
        let target = UiTarget { focus, generation };
        Self::sync_openclose_compartment(inner, target);
        if let Some(lb) =
            langbar_handle.filter(|_| inner.try_borrow().is_ok_and(|st| st.accepts_ui(target)))
        {
            if let Ok(h) = lb.try_borrow() {
                h.sync_status(direct_mode, false);
            }
        }

        // Treat pure-ghost preedit (post-commit Japanese next-word prediction & English inline assist)
        // as a sleek below-caret compact micro-pill so Dark Mode Chromium/Terminal never turns it
        // bright white and baseline alignment never drifts across Windows apps.
        let is_pure_ghost = action.preedit.visible
            && !action.preedit.text.is_empty()
            && !action.preedit.spans.is_empty()
            && action.preedit.spans.iter().all(|s| s.ghost);

        let mut edit_action = action.clone();
        if is_pure_ghost {
            edit_action.preedit.visible = false;
            edit_action.preedit.text.clear();
            edit_action.preedit.spans.clear();
        }
        let ghost_pill_text = if is_pure_ghost && !action.lookup.visible {
            Some(
                action
                    .preedit
                    .ghost_display
                    .clone()
                    .unwrap_or_else(|| action.preedit.text.clone()),
            )
        } else if !is_pure_ghost && action.preedit.visible && !action.lookup.visible {
            action
                .preedit
                .ghost_display
                .as_deref()
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        } else {
            None
        };
        let effective_lookup = if let Some(pill_text) = ghost_pill_text {
            crate::pipe_client::LookupView {
                candidate_id: None,
                visible: true,
                page_size: 1,
                cursor_pos: 0,
                cursor_visible: true,
                compact_chip: true,
                candidates: vec![pill_text],
                annotations: vec!["Tab".to_string()],
                tabs: Vec::new(),
                active_tab: 0,
                phase: "inline_ghost".to_string(),
                detail: String::new(),
            }
        } else {
            action.lookup.clone()
        };
        if is_pure_ghost {
            edit_action.lookup = effective_lookup.clone();
        }

        let only_if_composing = commit_requires_existing_composition(
            source == ActionSource::LocalRecovery,
            edit_action.commit_text.is_some(),
            has_active_comp_at_schedule,
            was_async_commit_queued,
        );
        let request = render && {
            let Ok(mut st) = inner.try_borrow_mut() else { return };
            if !st.accepts(context, generation, edit_action.commit_text.is_some()) {
                return;
            }
            st.edits.enqueue(PendingEdit {
                action: edit_action,
                generation,
                poll_focus: (source == ActionSource::Poll).then_some(focus),
                only_if_composing,
            })
        };
        if request {
            let _edit_guard = InternalEditGuard::new(inner);
            let deferred = Rc::new(Cell::new(false));
            let session: ITfEditSession = KaeruEditSession {
                deferred: Rc::clone(&deferred),
                inner: Rc::clone(inner),
                comp_sink: comp_sink.clone(),
                context: context.clone(),
                owner: generation,
                _dll_guard: crate::DllObjectGuard::new(),
            }
            .into();
            Self::request_readwrite_edit_session(context, client_id, &session);
            deferred.set(true);
        }

        // Lazily create popup ONLY when candidates are visible or a poll timer is requested
        let need_popup = direct_mode || (effective_lookup.visible && !effective_lookup.candidates.is_empty())
            || action.poll_after_ms.is_some();
        if need_popup {
            Self::ensure_popup(inner, comp_sink, target);
        }

        // Update candidate popup & poll timer
        if let Ok(st) = inner.try_borrow() {
            if !st.accepts_ui(target) {
                return;
            }
            if let Some(popup) = st.ui.popup.borrow().as_ref() {
                popup.update(&effective_lookup, st.last_anchor);
                if !st.accepts_ui(target) {
                    popup.hide();
                    return;
                }
            }
        }
        Self::update_poll_timer(inner, comp_sink, action, target);
    }

    fn update_poll_timer(
        inner: &Rc<RefCell<InnerState>>,
        comp_sink: &ITfCompositionSink,
        action: &IbusAction,
        target: UiTarget,
    ) {
        let Ok(st) = inner.try_borrow() else { return };
        if !st.accepts_ui(target) {
            return;
        }
        let armed = st
            .ui
            .popup
            .borrow()
            .as_ref()
            .is_some_and(|popup| popup.set_poll_timer(action.poll_after_ms, action.poll_id));
        drop(st);
        if !armed && action.poll_after_ms.is_some() {
            if let Some(id) = action.poll_id {
                Self::dispatch_pipe_cmd(
                    inner,
                    comp_sink,
                    json!({"type": "timer_failed", "context_id": action.context_id, "poll_id": id}),
                );
            }
        }
    }

    // A queued edit or prediction can outlive a manual privacy change. Never
    // reconnect or resend its text to establish permission.
    fn validate_deferred(inner: &Rc<RefCell<InnerState>>, action: &IbusAction) -> bool {
        let Ok(st) = inner.try_borrow() else { return false };
        if st.context_id != action.context_id || action.privacy_generation == 0 {
            return false;
        }
        let pipe = Rc::clone(&st.pipe);
        drop(st);
        let check = json!({
            "type": "validate_edit", "context_id": action.context_id,
            "privacy_generation": action.privacy_generation, "commit_id": action.commit_id,
        });
        let response = pipe.try_borrow_mut().ok().and_then(|mut pipe| {
            pipe.send_request_with_timeout(&check.to_string(), FAST_IO_TIMEOUT_MS, false)
        });
        response.is_some_and(|result| result.handled)
    }

    fn poll_english_reply(inner: &Rc<RefCell<InnerState>>, target: UiTarget) -> bool {
        let Ok(mut st) = inner.try_borrow_mut() else { return true };
        let Some(rx) = st.ui.english_reply.take() else { return false };
        match rx.try_recv() {
            Err(std::sync::mpsc::TryRecvError::Empty) => {
                st.ui.await_english(rx);
            }
            Ok(Some(action)) if st.direct_mode && action.state.direct_mode && !action.handled
                && action.commit_text.is_none() && st.composition.is_none() => {
                let Some(ctx) = st.active_context.clone() else { return true };
                let client_id = st.client_id;
                drop(st);
                if Self::validate_deferred(inner, &action) {
                    Self::show_english_prediction(inner, &ctx, client_id, &action, target);
                }
            }
            _ => st.pending_reset = true,
        }
        true
    }

    fn show_english_prediction(
        inner: &Rc<RefCell<InnerState>>,
        context: &ITfContext,
        client_id: u32,
        action: &IbusAction,
        target: UiTarget,
    ) {
        if !inner.try_borrow().is_ok_and(|st| st.accepts_ui(target)) {
            return;
        }
        let show_ghost_chip = action.preedit.visible && !action.preedit.text.is_empty();
        let mut ghost_anchor: Option<RECT> = None;
        if show_ghost_chip {
            let cap = Rc::new(RefCell::new(None::<RECT>));
            let reader: ITfEditSession = ReadCaretRectSession {
                context: context.clone(),
                out: Rc::clone(&cap),
                _dll_guard: crate::DllObjectGuard::new(),
            }
            .into();
            unsafe {
                let _ = context.RequestEditSession(
                    client_id,
                    &reader,
                    TF_ES_SYNC | TF_ES_READ,
                );
            }
            ghost_anchor = cap
                .borrow_mut()
                .take()
                .or_else(|| unsafe { query_caret_fallback_rect() });
        }
        if let Ok(mut st) = inner.try_borrow_mut() {
            if !st.accepts_ui(target) || st.ui.english_reply.borrow().is_some() {
                return;
            }
            if let Some(rc) = ghost_anchor {
                st.last_anchor = Some(rc);
            }
            if show_ghost_chip {
                let anchor = ghost_anchor.or(st.last_anchor);
                if let Some(popup) = st.ui.popup.borrow().as_ref() {
                    let pill_text = action
                        .preedit
                        .ghost_display
                        .clone()
                        .unwrap_or_else(|| action.preedit.text.clone());
                    let chip = crate::pipe_client::LookupView {
                        candidate_id: None,
                        visible: true,
                        page_size: 1,
                        cursor_pos: 0,
                        cursor_visible: true,
                        compact_chip: true,
                        candidates: vec![pill_text],
                        annotations: vec!["Tab".to_string()],
                        tabs: Vec::new(),
                        active_tab: 0,
                        phase: "english_ghost".to_string(),
                        detail: String::new(),
                    };
                    popup.update(&chip, anchor);
                }
            } else if action.dismiss_ui {
                if let Some(popup) = st.ui.popup.borrow().as_ref() {
                    popup.hide();
                }
            }
            if let Some(popup) = st.ui.popup.borrow().as_ref() {
                if st.accepts_ui(target) {
                    popup.set_poll_timer(action.poll_after_ms, None);
                } else {
                    popup.hide();
                }
            }
        }
    }

    fn dispatch_pipe_cmd(
        inner: &Rc<RefCell<InnerState>>,
        comp_sink: &ITfCompositionSink,
        payload: serde_json::Value,
    ) {
        let (context, target, pipe_rc) = {
            let Ok(st) = inner.try_borrow() else { return };
            let Some(ctx) = st.active_context.clone() else {
                return;
            };
            let target = UiTarget {
                focus: st.ui.focus.get(),
                generation: st.generation,
            };
            if !st.accepts_ui(target) {
                return;
            }
            (ctx, target, Rc::clone(&st.pipe))
        };
        // Both TSF scope reads and compartment queries may re-enter the focus callbacks.
        let eligible = || {
            Self::refresh_scope(inner, &context).is_some()
                && inner.try_borrow().is_ok_and(|st| st.accepts_ui(target))
        };
        if !eligible() {
            return;
        }
        if payload["type"] == "poll"
            && payload["poll_id"].is_null()
            && Self::poll_english_reply(inner, target)
        {
            return;
        }
        // A mode key may be the first event for the newly focused field.
        if payload["type"] == "ime_key_event" {
            let Ok(st) = inner.try_borrow() else { return };
            let focus = st.pending_focus_in;
            let scope = st.scope;
            let cid = st.context_id.clone();
            drop(st);
            let Ok(mut pipe) = pipe_rc.try_borrow_mut() else {
                return;
            };
            if focus || !pipe.is_connected() {
                let app_id = crate::pipe_client::host_app_id();
                let request = json!({"type":"focus_in", "context_id":cid, "app_id":app_id});
                if pipe.send_request_fast(&request.to_string()).is_none() {
                    return;
                }
            }
            if pipe
                .send_request_with_timeout(&scope.command(&cid), FAST_IO_TIMEOUT_MS, false)
                .is_none()
            {
                return;
            }
        }
        let (source, timeout) = match payload["type"].as_str() {
            Some("poll" | "timer_failed") => (ActionSource::Poll, FAST_IO_TIMEOUT_MS),
            _ => (ActionSource::Input, DEFAULT_IO_TIMEOUT_MS),
        };
        let act_opt = pipe_rc
            .try_borrow_mut()
            .ok()
            .and_then(|mut p| p.send_request_with_timeout(&payload.to_string(), timeout, false));
        let Some(act) = act_opt else { return };
        if act.handled && !eligible() {
            return;
        }
        let (lb_opt, synced_direct_mode) = {
            let Ok(mut st) = inner.try_borrow_mut() else {
                return;
            };
            if !st.accepts_ui(target) {
                return;
            }
            let has_active_comp = st.composition.is_some() && !st.pure_ghost_composition;
            st.mode_kind = reconcile_poll_action(st.mode_kind, has_active_comp, &act);
            if act.handled || !has_active_comp {
                st.direct_mode = act.state.direct_mode;
            }
            (st.langbar_handle.clone(), st.direct_mode)
        };
        if let Some(ref lb) = lb_opt {
            if let Ok(h) = lb.try_borrow() {
                h.sync_direct_mode(synced_direct_mode);
            }
        }
        if !inner.try_borrow().is_ok_and(|st| st.accepts_ui(target)) {
            return;
        }
        if act.handled {
            Self::apply_action_with_context(inner, comp_sink, &context, &act, target.focus, source);
        } else if act.poll_after_ms.is_some() {
            Self::update_poll_timer(inner, comp_sink, &act, target);
        }
    }

    fn activate_impl(&self, ptim: Option<&ITfThreadMgr>, tid: u32, dwflags: u32) -> WinResult<()> {
        if (dwflags & TF_TMAE_NOACTIVATETIP) != 0 {
            return Ok(());
        }
        let Some(thread_mgr) = ptim else {
            return Err(E_FAIL.into());
        };
        let secure_mode = (dwflags & TF_TMAE_SECUREMODE) != 0;
        let ui_element_only = (dwflags & TF_TMAE_UIELEMENTENABLEDONLY) != 0;
        let comless = (dwflags & TF_TMAE_COMLESS) != 0;

        let sink_unk: IUnknown = unsafe { self.cast()? };
        let comp_sink: ITfCompositionSink = unsafe { self.cast()? };

        let mut sinks = ThreadSinks {
            source: thread_mgr.cast()?,
            cookies: Vec::new(),
            keys: None,
        };
        self.ui.update_focus(FocusEvent::Profile(true));
        for iid in [
            ITfThreadMgrEventSink::IID,
            ITfActiveLanguageProfileNotifySink::IID,
            ITfThreadFocusSink::IID,
        ] {
            sinks
                .cookies
                .push(unsafe { sinks.source.AdviseSink(&iid, &sink_unk)? });
        }
        let focused = unsafe { thread_mgr.IsThreadFocus()? }.as_bool();
        self.ui.update_focus(FocusEvent::Thread(focused));

        // Advise ITfKeyEventSink
        let key_mgr: ITfKeystrokeMgr = thread_mgr.cast()?;
        let key_sink: ITfKeyEventSink = unsafe { self.cast()? };
        unsafe {
            key_mgr.AdviseKeyEventSink(tid, &key_sink, true)?;
        }

        sinks.keys = Some((key_mgr, tid));

        let focused_ctx = unsafe {
            thread_mgr
                .GetFocus()
                .ok()
                .and_then(|dm| dm.GetTop().ok())
        };
        let initial_disabled = focused_ctx.is_none()
            || Self::is_context_disabled(Some(thread_mgr), focused_ctx.as_ref());

        // Register Windows 11 taskbar IME indicator (`あ`/`A` + right-click "Kaeru IME 設定...").
        // Skip under SECUREMODE, UIELEMENTENABLEDONLY, or COMLESS (e.g. SearchHost / StartMenu
        // shell threads where taskbar LRPC callbacks during Activate can stall the Start flyout!).
        let (registered_lb, lb_handle_opt) = if !secure_mode && !ui_element_only && !comless {
            let inner_set = Rc::clone(&self.inner);
            let sink_set = comp_sink.clone();
            let inner_tog = Rc::clone(&self.inner);
            let sink_tog = comp_sink.clone();
            let (lb_item, lb_handle) = KaeruLangBarButton::create(
                false,
                initial_disabled,
                Box::new(move |direct| {
                    let cid = inner_set
                        .try_borrow()
                        .map(|s| s.context_id.clone())
                        .unwrap_or_default();
                    let key = if direct {
                        ImeKey::SwitchDirectMode
                    } else {
                        ImeKey::SwitchKanaMode
                    };
                    Self::dispatch_pipe_cmd(
                        &inner_set,
                        &sink_set,
                        json!({"type": "ime_key_event", "context_id": cid, "key": key, "mods": ImeModifiers::default()}),
                    );
                }),
                Box::new(move || {
                    let cid = inner_tog
                        .try_borrow()
                        .map(|s| s.context_id.clone())
                        .unwrap_or_default();
                    Self::dispatch_pipe_cmd(
                        &inner_tog,
                        &sink_tog,
                        json!({"type": "ime_key_event", "context_id": cid, "key": ImeKey::ToggleDirectMode, "mods": ImeModifiers::default()}),
                    );
                }),
            );
            let reg = if let Ok(lb_mgr) = thread_mgr.cast::<ITfLangBarItemMgr>() {
                unsafe { lb_mgr.AddItem(&lb_item).ok().map(|()| lb_item) }
            } else {
                None
            };
            (reg, Some(lb_handle))
        } else {
            (None, None)
        };

        let sink_ctx = if !comless && !secure_mode {
            focused_ctx.clone()
        } else {
            None
        };
        let atoms = DisplayAttrAtoms::register();
        if let Ok(mut st) = self.inner.try_borrow_mut() {
            st.thread_mgr = Some(thread_mgr.clone());
            st.client_id = tid;
            st.active_context = focused_ctx;
            // Zero I/O & zero HWND creation during `Activate`: popup and IPC worker are both
            // lazily created on actual user typing (`OnKeyDown`), keeping Win-key Start/Search
            // activation 100% instantaneous and deadlock-free!
            st.ui.popup.take();
            st.langbar_item = registered_lb;
            st.langbar_handle = lb_handle_opt.as_ref().map(Rc::clone);
            st.display_atoms = atoms;
            st.secure_mode = secure_mode;
            st.ui_element_only = ui_element_only;
            st.pending_focus_in = !secure_mode;
            st.pending_clear_idle_context = false;
        }
        self.thread_sinks.set(Some(sinks));
        self.advise_text_edit_sink(sink_ctx.as_ref());
        Ok(())
    }

    fn unadvise_text_edit_sink(&self) {
        let taken = if let Ok(mut st) = self.inner.try_borrow_mut() {
            let ctx = st.text_edit_sink_context.take();
            let cookie = std::mem::replace(&mut st.text_edit_sink_cookie, TF_INVALID_COOKIE);
            (ctx, cookie)
        } else {
            (None, TF_INVALID_COOKIE)
        };
        // Drop InnerState borrow before calling into COM (`UnadviseSink` may re-enter).
        if let (Some(ctx), cookie) = taken {
            if cookie != TF_INVALID_COOKIE {
                if let Ok(src) = ctx.cast::<ITfSource>() {
                    unsafe {
                        let _ = src.UnadviseSink(cookie);
                    }
                }
            }
        }
    }

    fn advise_text_edit_sink(&self, new_ctx: Option<&ITfContext>) {
        self.unadvise_text_edit_sink();
        let Some(ctx) = new_ctx else {
            return;
        };
        let Ok(sink_unk) = (unsafe { self.cast::<IUnknown>() }) else {
            return;
        };
        let Ok(src) = ctx.cast::<ITfSource>() else {
            return;
        };
        if let Ok(cookie) = unsafe { src.AdviseSink(&ITfTextEditSink::IID, &sink_unk) } {
            if let Ok(mut st) = self.inner.try_borrow_mut() {
                st.text_edit_sink_cookie = cookie;
                st.text_edit_sink_context = Some(ctx.clone());
            } else {
                unsafe {
                    let _ = src.UnadviseSink(cookie);
                }
            }
        }
    }
}

impl ITfTextInputProcessor_Impl for KaeruTextService_Impl {
    fn Activate(&self, ptim: Option<&ITfThreadMgr>, tid: u32) -> WinResult<()> {
        self.activate_impl(ptim, tid, 0)
    }

    fn Deactivate(&self) -> WinResult<()> {
        self.ui.update_focus(FocusEvent::Profile(false));
        self.thread_sinks.take();
        self.unadvise_text_edit_sink();
        let pipe_to_disconnect = if let Ok(mut st) = self.inner.try_borrow_mut() {
            st.replace_context(None);
            st.ui.popup.take();
            st.pending_reset = false;

            if let Some(tm) = st.thread_mgr.take() {
                if let Some(lb_item) = st.langbar_item.take() {
                    if let Ok(lb_mgr) = tm.cast::<ITfLangBarItemMgr>() {
                        unsafe {
                            let _ = lb_mgr.RemoveItem(&lb_item);
                        }
                    }
                }
                st.langbar_handle = None;
            }
            Some(Rc::clone(&st.pipe))
        } else {
            None
        };
        if let Some(pipe_rc) = pipe_to_disconnect {
            if let Ok(mut pipe) = pipe_rc.try_borrow_mut() {
                pipe.disconnect();
            }
        }
        Ok(())
    }
}

impl ITfFunctionProvider_Impl for KaeruTextService_Impl {
    fn GetType(&self) -> WinResult<GUID> {
        Ok(CLSID_KAERU_TSF)
    }

    fn GetDescription(&self) -> WinResult<BSTR> {
        Ok(BSTR::from("Kaeru IME"))
    }

    fn GetFunction(&self, _rguid: *const GUID, riid: *const GUID) -> WinResult<IUnknown> {
        if riid.is_null() {
            return Err(E_INVALIDARG.into());
        }
        if unsafe { *riid } == ITfFnConfigure::IID {
            let cfg: ITfFnConfigure = unsafe { self.cast()? };
            return Ok(cfg.into());
        }
        Err(E_NOINTERFACE.into())
    }
}

impl ITfFunction_Impl for KaeruTextService_Impl {
    fn GetDisplayName(&self) -> WinResult<BSTR> {
        Ok(BSTR::from("Kaeru IME 設定"))
    }
}

impl ITfFnConfigure_Impl for KaeruTextService_Impl {
    fn Show(
        &self,
        _hwndparent: HWND,
        _langid: u16,
        _rguidprofile: *const GUID,
    ) -> WinResult<()> {
        launch_kaeru_settings()
    }
}

impl ITfDisplayAttributeProvider_Impl for KaeruTextService_Impl {
    fn EnumDisplayAttributeInfo(&self) -> WinResult<IEnumTfDisplayAttributeInfo> {
        Ok(enum_display_attributes())
    }

    fn GetDisplayAttributeInfo(&self, guid: *const GUID) -> WinResult<ITfDisplayAttributeInfo> {
        if guid.is_null() {
            return Err(E_INVALIDARG.into());
        }
        get_display_attribute_info(unsafe { *guid })
    }
}

impl ITfTextInputProcessorEx_Impl for KaeruTextService_Impl {
    fn ActivateEx(&self, ptim: Option<&ITfThreadMgr>, tid: u32, dwflags: u32) -> WinResult<()> {
        self.activate_impl(ptim, tid, dwflags)
    }
}

impl ITfActiveLanguageProfileNotifySink_Impl for KaeruTextService_Impl {
    fn OnActivated(&self, clsid: *const GUID, profile: *const GUID, active: BOOL) -> WinResult<()> {
        // Language-only notifications can have null identifiers.
        if unsafe { clsid.as_ref() } == Some(&CLSID_KAERU_TSF)
            && unsafe { profile.as_ref() } == Some(&GUID_KAERU_PROFILE)
        {
            self.ui.update_focus(FocusEvent::Profile(active.as_bool()));
        }
        Ok(())
    }
}

impl ITfThreadFocusSink_Impl for KaeruTextService_Impl {
    fn OnSetThreadFocus(&self) -> WinResult<()> {
        self.ui.update_focus(FocusEvent::Thread(true));
        Ok(())
    }

    fn OnKillThreadFocus(&self) -> WinResult<()> {
        self.ui.update_focus(FocusEvent::Thread(false));
        Ok(())
    }
}

impl ITfThreadMgrEventSink_Impl for KaeruTextService_Impl {
    fn OnInitDocumentMgr(&self, _pdim: Option<&ITfDocumentMgr>) -> WinResult<()> {
        Ok(())
    }
    fn OnUninitDocumentMgr(&self, _pdim: Option<&ITfDocumentMgr>) -> WinResult<()> {
        Ok(())
    }
    fn OnSetFocus(
        &self,
        pdimfocus: Option<&ITfDocumentMgr>,
        _pdimprevfocus: Option<&ITfDocumentMgr>,
    ) -> WinResult<()> {
        let focus = self.ui.focus.get();
        let new_ctx = pdimfocus.and_then(|dm| unsafe { dm.GetTop().ok() });
        let (lb_opt, direct_mode, tm_opt, client_id, secure_mode, generation) = {
            let Ok(mut st) = self.inner.try_borrow_mut() else {
                return Ok(());
            };
            st.replace_context(new_ctx.as_ref());
            st.scope = FieldScope::Sensitive;
            (
                st.langbar_handle.clone(),
                st.direct_mode,
                st.thread_mgr.clone(),
                st.client_id,
                st.secure_mode,
                st.generation,
            )
        };
        if !secure_mode {
            self.advise_text_edit_sink(new_ctx.as_ref());
        }
        let scope = if !secure_mode {
            new_ctx.as_ref().map_or(FieldScope::Sensitive, |ctx| {
                KaeruTextService::query_scope(ctx, client_id)
            })
        } else {
            FieldScope::Sensitive
        };
        if let Ok(mut st) = self.inner.try_borrow_mut() {
            if st.generation != generation || st.active_context != new_ctx {
                return Ok(());
            }
            st.scope = scope;
            st.block_host_text |= new_ctx.is_some() && scope != FieldScope::Normal;
        }
        let disabled = new_ctx.is_none()
            || scope == FieldScope::Sensitive
            || KaeruTextService::is_context_disabled(tm_opt.as_ref(), new_ctx.as_ref());
        if !disabled {
            KaeruTextService::sync_openclose_compartment(
                &self.inner,
                UiTarget { focus, generation },
            );
        }
        if !self.ui.focus.get().accepts(focus) {
            return Ok(());
        }
        if let Some(ref lb) = lb_opt {
            if let Ok(h) = lb.try_borrow() {
                h.sync_status(direct_mode, disabled);
            }
        }
        Ok(())
    }
    fn OnPushContext(&self, pic: Option<&ITfContext>) -> WinResult<()> {
        let (should_advise, client_id, generation, changed) = {
            let Ok(mut st) = self.inner.try_borrow_mut() else {
                return Ok(());
            };
            let changed = st.active_context.as_ref() != pic;
            if changed {
                st.replace_context(pic);
            }
            st.scope = FieldScope::Sensitive;
            (!st.secure_mode, st.client_id, st.generation, changed)
        };
        if should_advise {
            self.advise_text_edit_sink(pic);
            let scope = pic.map_or(FieldScope::Sensitive, |ctx| {
                KaeruTextService::query_scope(ctx, client_id)
            });
            if let Ok(mut st) = self.inner.try_borrow_mut() {
                if st.generation == generation && st.active_context.as_ref() == pic {
                    if scope == FieldScope::Sensitive && !changed {
                        st.replace_context(pic);
                    }
                    st.scope = scope;
                    st.block_host_text |= pic.is_some() && scope != FieldScope::Normal;
                }
            }
        }
        Ok(())
    }
    fn OnPopContext(&self, pic: Option<&ITfContext>) -> WinResult<()> {
        // GetFocus/GetTop can re-enter. Retire the popped target first.
        let (tm, generation) = {
            let Ok(mut st) = self.inner.try_borrow_mut() else {
                return Ok(());
            };
            if st.active_context.as_ref() != pic {
                return Ok(());
            }
            st.replace_context(None);
            (st.thread_mgr.clone(), st.generation)
        };
        let top = tm.and_then(|tm| unsafe { tm.GetFocus().ok()?.GetTop().ok() });
        if !self
            .inner
            .try_borrow()
            .is_ok_and(|st| st.generation == generation)
        {
            return Ok(());
        }
        self.OnPushContext(top.as_ref().filter(|ctx| Some(*ctx) != pic))
    }
}

impl ITfTextEditSink_Impl for KaeruTextService_Impl {
    fn OnEndEdit(
        &self,
        pic: Option<&ITfContext>,
        _ecreadonly: u32,
        peditrecord: Option<&ITfEditRecord>,
    ) -> WinResult<()> {
        let sel_changed = peditrecord.is_some_and(|rec| unsafe {
            rec.GetSelectionStatus()
                .map(|b| b.as_bool())
                .unwrap_or(false)
        });
        if !sel_changed {
            return Ok(());
        }
        let (need_clear_ghost, client_id, active_ctx) = {
            let Ok(mut st) = self.inner.try_borrow_mut() else {
                return Ok(());
            };
            if st.active_context.as_ref() != pic
                || !matches!(st.mode_kind, InputModeKind::ZeroQuery { .. })
            {
                return Ok(());
            }
            if st.internal_edit_depth > 0
                || st
                    .last_internal_edit_at
                    .is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(40))
            {
                return Ok(());
            }
            st.mode_kind = InputModeKind::Idle;
            st.pending_clear_idle_context = true;
            st.ui.dismiss();
            let cid = st.context_id.clone();
            let sent = st
                .pipe
                .try_borrow_mut()
                .map(|mut pipe| {
                    pipe.send_fire_and_forget_if_connected(
                        &json!({"type": "reset", "context_id": cid}).to_string(),
                    )
                })
                .unwrap_or(false);
            st.pending_reset = next_pending_reset_after_notify(st.pending_reset, sent);
            (
                st.pure_ghost_composition,
                st.client_id,
                st.active_context.clone(),
            )
        };
        if need_clear_ghost {
            if let Some(ctx) = pic.cloned().or(active_ctx) {
                let _edit_guard = InternalEditGuard::new(&self.inner);
                let session: ITfEditSession = ClearGhostEditSession {
                    inner: Rc::clone(&self.inner),
                    context: ctx.clone(),
                    _dll_guard: crate::DllObjectGuard::new(),
                }
                .into();
                unsafe {
                    let _ = ctx.RequestEditSession(
                        client_id,
                        &session,
                        TF_ES_ASYNCDONTCARE | TF_ES_READWRITE,
                    );
                }
            }
        }
        Ok(())
    }
}

impl ITfKeyEventSink_Impl for KaeruTextService_Impl {
    fn OnSetFocus(&self, _fforeground: BOOL) -> WinResult<()> {
        Ok(())
    }

    fn OnTestKeyDown(
        &self,
        pic: Option<&ITfContext>,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> WinResult<BOOL> {
        let Some(ctx) = pic else {
            return Ok(false.into());
        };
        let focus = self.ui.focus.get();
        if !focus.active() {
            return Ok(false.into());
        }
        let Some(scope) = KaeruTextService::refresh_scope(&self.inner, ctx) else {
            return Ok(false.into());
        };
        let (key, mods) = translate_win32_key(wparam.0, lparam.0);
        let Ok(mut st) = self.inner.try_borrow_mut() else {
            return Ok(false.into());
        };
        if !self.ui.focus.get().accepts(focus) {
            return Ok(false.into());
        }
        // Decide locally after the host confirms the current scope.
        // CRITICAL: Never perform blocking IPC inside `OnTestKeyDown`!
        let has_active_comp = st.composition.is_some() && !st.pure_ghost_composition;
        let has_any_comp = st.composition.is_some();
        let can_try = st
            .pipe
            .try_borrow()
            .map(|p| p.can_attempt_io())
            .unwrap_or(false);
        let decision = decide_test_key_down(
            st.mode_kind,
            st.direct_mode,
            has_active_comp,
            has_any_comp,
            can_try,
            key,
            mods,
        );
        if st.direct_mode && !has_any_comp && matches!(key, ImeKey::Tab | ImeKey::Escape)
            && !st.ui.popup.borrow().as_ref().is_some_and(CandidatePopup::has_completion)
        {
            st.ui.english_reply.take();
            st.pending_reset = true;
            if let Some(popup) = st.ui.popup.borrow().as_ref() {
                popup.cancel_poll();
            }
            return Ok(false.into());
        }
        if st.direct_mode && !has_any_comp && observe_direct_key(key, mods) {
            // Returning TRUE here can swallow the character even when OnKeyDown
            // later returns FALSE. Keep prediction strictly observational.
            st.ui.dismiss();
            if !self.ui.focus.get().accepts(focus) || !can_try || st.ui.popup.borrow().is_none() {
                st.pending_reset = true;
                return Ok(false.into());
            }
            if scope == FieldScope::Normal {
                let reply = st.pipe.try_borrow().ok().and_then(|pipe| pipe.observe_key(
                    &st.context_id, st.pending_focus_in || st.pending_reset,
                    json!({"type":"ime_key_event","context_id":st.context_id,"key":key,"mods":mods}).to_string(),
                ));
                st.pending_reset = reply.is_none();
                if let Some(rx) = reply {
                    st.pending_focus_in = false;
                    st.ui.await_english(rx);
                }
            }
            return Ok(false.into());
        }
        if decision.dismiss_zero_query {
            st.mode_kind = InputModeKind::Idle;
            if decision.clear_idle_context {
                st.pending_clear_idle_context = true;
            }
            st.ui.dismiss();
            let cid = st.context_id.clone();
            let sent = st
                .pipe
                .try_borrow_mut()
                .map(|mut pipe| {
                    pipe.send_fire_and_forget_if_connected(
                        &json!({"type": "reset", "context_id": cid}).to_string(),
                    )
                })
                .unwrap_or(false);
            st.pending_reset = next_pending_reset_after_notify(st.pending_reset, sent);
            let need_clear_ghost = st.pure_ghost_composition;
            let client_id = st.client_id;
            drop(st);
            if need_clear_ghost {
                if let Some(ctx) = pic {
                    KaeruTextService::clear_pure_ghost_composition(&self.inner, ctx, client_id);
                }
            }
            return Ok(false.into());
        }
        if decision.clear_idle_context {
            st.pending_clear_idle_context = true;
        }
        Ok(decision.eat_key.into())
    }

    fn OnTestKeyUp(
        &self,
        _pic: Option<&ITfContext>,
        _wparam: WPARAM,
        _lparam: LPARAM,
    ) -> WinResult<BOOL> {
        Ok(false.into())
    }

    fn OnKeyDown(
        &self,
        pic: Option<&ITfContext>,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> WinResult<BOOL> {
        let Some(context) = pic else {
            return Ok(false.into());
        };
        let focus = self.ui.focus.get();
        if !focus.active() {
            return Ok(false.into());
        }
        let Some(scope) = KaeruTextService::refresh_scope(&self.inner, context) else {
            return Ok(false.into());
        };
        if !self.ui.focus.get().accepts(focus) {
            return Ok(false.into());
        }
        let (
            direct_mode_cached,
            mode_kind_before_ipc,
            has_active_comp_before_ipc,
            generation,
            is_idle_start,
            client_id_for_read,
            pending_clear,
            pending_focus_in,
            pending_reset,
            cid,
            pipe_rc,
        ) = match self.inner.try_borrow_mut() {
            Ok(mut st) => {
                // Cancel any pending live-conversion `WM_TIMER` poll before handling a new key
                // (parity with macOS `cancelPoll()` and Linux `g_source_remove()`).
                if let Some(popup) = st.ui.popup.borrow().as_ref() {
                    popup.cancel_poll();
                }
                st.ui.english_reply.take();
                if st.active_context.as_ref() != Some(context) {
                    st.replace_context(Some(context));
                }
                let p_focus = st.pending_focus_in;
                st.pending_focus_in = false;
                let p_reset = st.pending_reset;
                let p_clear = st.pending_clear_idle_context;
                st.pending_clear_idle_context = false;
                let has_active_comp = st.composition.is_some() && !st.pure_ghost_composition;
                (
                    st.direct_mode,
                    st.mode_kind,
                    has_active_comp,
                    st.generation,
                    matches!(
                        st.mode_kind,
                        InputModeKind::Idle | InputModeKind::ZeroQuery { .. }
                    ) && st.composition.is_none(),
                    st.client_id,
                    p_clear,
                    p_focus,
                    p_reset,
                    st.context_id.clone(),
                    Rc::clone(&st.pipe),
                )
            }
            Err(_) => return Ok(false.into()),
        };
        let (key, mods) = translate_win32_key(wparam.0, lparam.0);
        let comp_sink: ITfCompositionSink = unsafe { self.cast()? };

        let target = UiTarget { focus, generation };
        let apply = |action: &IbusAction, source| {
            KaeruTextService::apply_action_with_context(
                &self.inner,
                &comp_sink,
                context,
                action,
                focus,
                source,
            );
        };

        // Deferred first-key focus_in (keeps Activate/OnSetFocus 100% zero-I/O on the UI thread!)
        if pending_focus_in || !pipe_rc.try_borrow().is_ok_and(|p| p.is_connected()) {
            let app_id = crate::pipe_client::host_app_id();
            if let Ok(mut pipe) = pipe_rc.try_borrow_mut() {
                if pipe
                    .send_request_fast(
                        &json!({"type": "focus_in", "context_id": cid, "app_id": app_id})
                            .to_string(),
                    )
                    .is_none()
                {
                    return Ok(false.into());
                }
            }
        }

        // Deferred reset flush: if a prior local commit/cancel or termination could not notify
        // `tsf-server` (e.g. pipe timed out / disconnected / in cooldown), flush `reset`
        // synchronously before surrounding-text sync or key dispatch so stale server `Composing`
        // state is never resurrected after reconnect.
        if pending_reset {
            let flushed_ok = pipe_rc
                .try_borrow_mut()
                .ok()
                .and_then(|mut pipe| {
                    pipe.send_request_fast(&json!({"type": "reset", "context_id": cid}).to_string())
                })
                .is_some();
            if let Ok(mut st) = self.inner.try_borrow_mut() {
                st.pending_reset = next_pending_reset_after_flush(flushed_ok);
            }
        }

        // OS responsibility #1: read surrounding text (both `left_context` and `right_context`)
        // from the focused Windows app when starting a new composition from `Idle`.
        let Some(permission) = pipe_rc.try_borrow_mut().ok().and_then(|mut pipe| {
            pipe.send_request_with_timeout(&scope.command(&cid), FAST_IO_TIMEOUT_MS, false)
        }) else {
            return Ok(false.into());
        };
        if !permission.handled || permission.privacy_generation == 0 {
            return Ok(false.into());
        }
        let can_read = self.inner.try_borrow_mut().is_ok_and(|mut st| {
            if st.preedit_generation != permission.privacy_generation {
                st.last_preedit.clear();
                st.preedit_generation = 0;
                if let Some(popup) = st.ui.popup.borrow().as_ref() {
                    popup.hide();
                }
            }
            st.block_host_text |= !permission.allow_host_text;
            !st.block_host_text && st.accepts(context, generation, false)
        });
        if is_idle_start && scope == FieldScope::Normal && can_read {
            let captured = Rc::new(RefCell::new(None::<(String, String)>));
            let reader: ITfEditSession = ReadSurroundingSession {
                context: context.clone(),
                out: Rc::clone(&captured),
                _dll_guard: crate::DllObjectGuard::new(),
            }
            .into();
            unsafe {
                let _ =
                    context.RequestEditSession(client_id_for_read, &reader, TF_ES_SYNC | TF_ES_READ);
            }
            if !self.ui.focus.get().accepts(focus) {
                return Ok(false.into());
            }
            let pair_opt = captured.borrow_mut().take();
            let sync_pair = match pair_opt {
                Some((raw_l, raw_r)) => {
                    let l = sanitize_surrounding_text(&raw_l);
                    let r = sanitize_surrounding_text(&raw_r);
                    let cursor_pos = l.chars().count() as u32;
                    Some((format!("{l}{r}"), cursor_pos))
                }
                // If app didn't supply surrounding text after Enter/Arrow/Backspace, clear stale context!
                None if pending_clear => Some((String::new(), 0)),
                None => None,
            };
            if let Some((text_all, cursor_pos)) = sync_pair {
                if let Ok(mut pipe) = pipe_rc.try_borrow_mut() {
                    let _ = pipe.send_ack_fast(
                        &json!({
                            "type": "set_surrounding_text",
                            "context_id": cid,
                            "text": text_all,
                            "cursor_pos": cursor_pos,
                        })
                        .to_string(),
                    );
                }
            }

            // Reconvert currently selected text when Henkan/Convert is pressed while Idle
            if !direct_mode_cached && !mods.ctrl && !mods.alt && key == ImeKey::Convert {
                let sel_cap = Rc::new(RefCell::new(None::<String>));
                let sel_reader: ITfEditSession = ReadSelectionSession {
                    context: context.clone(),
                    out: Rc::clone(&sel_cap),
                    _dll_guard: crate::DllObjectGuard::new(),
                }
                .into();
                unsafe {
                    let _ = context.RequestEditSession(
                        client_id_for_read,
                        &sel_reader,
                        TF_ES_SYNC | TF_ES_READ,
                    );
                }
                if !self.ui.focus.get().accepts(focus) {
                    return Ok(false.into());
                }
                let sel_taken = sel_cap.borrow_mut().take();
                if let Some(sel_text) = sel_taken {
                    let trimmed = sanitize_surrounding_text(&sel_text).trim().to_string();
                    if !trimmed.is_empty() {
                        let act_opt = pipe_rc.try_borrow_mut().ok().and_then(|mut pipe| {
                            pipe.send_request(
                                &json!({
                                    "type": "reconvert",
                                    "context_id": cid,
                                    "text": trimmed,
                                })
                                .to_string(),
                            )
                        });
                        if let Some(act) = act_opt {
                            if act.handled {
                                apply(&act, ActionSource::Input);
                                return Ok(true.into());
                            }
                        }
                    }
                }
            }
        }

        if !self.ui.focus.get().accepts(focus) {
            return Ok(false.into());
        }
        // OS responsibility #2: forward OS-agnostic `(ImeKey, ImeModifiers)` to the shared FSM
        // core via the background IPC worker (with zero `InnerState` borrow held during wait!).
        let timeout_ms =
            key_request_timeout_ms(key, mods, mode_kind_before_ipc, has_active_comp_before_ipc);
        let act_opt = pipe_rc.try_borrow_mut().ok().and_then(|mut pipe| {
            pipe.send_request_with_timeout(
                &json!({
                    "type": "ime_key_event",
                    "context_id": cid,
                    "key": key,
                    "mods": mods,
                })
                .to_string(),
                timeout_ms,
                false,
            )
        });

        if KaeruTextService::refresh_scope(&self.inner, context) != Some(scope)
            || !self
                .inner
                .try_borrow()
                .is_ok_and(|st| st.accepts(context, generation, false))
        {
            return Ok(false.into());
        }
        let (has_active_comp_now, last_preedit_now, direct_mode_now) = self
            .inner
            .try_borrow()
            .map(|st| {
                (
                    st.composition.is_some() && !st.pure_ghost_composition
                        && permission.can_recover_preedit(st.preedit_generation, act_opt.as_ref()),
                    st.last_preedit.clone(),
                    st.direct_mode,
                )
            })
            .unwrap_or((false, String::new(), direct_mode_cached));

        // OS responsibility #3: sync authoritative FSM state & render preedit/commit/popup,
        // or run local Enter/Escape recovery if IPC failed/desynced with an open composition.
        match resolve_key_down_outcome(
            key,
            mods,
            has_active_comp_now,
            &last_preedit_now,
            &cid,
            direct_mode_now,
            act_opt,
        ) {
            KeyDownOutcome::ApplyServerAction { action, consumed } => {
                apply(&action, ActionSource::Input);
                Ok(consumed.into())
            }
            KeyDownOutcome::ApplyLocalRecovery { mut action, send_reset } => {
                action.privacy_generation = permission.privacy_generation;
                apply(&action, ActionSource::LocalRecovery);
                if send_reset {
                    let sent = pipe_rc
                        .try_borrow_mut()
                        .map(|mut pipe| {
                            pipe.send_fire_and_forget_if_connected(
                                &json!({"type": "reset", "context_id": cid}).to_string(),
                            )
                        })
                        .unwrap_or(false);
                    if let Ok(mut st) = self.inner.try_borrow_mut() {
                        st.pending_reset = next_pending_reset_after_notify(st.pending_reset, sent);
                    }
                }
                Ok(true.into())
            }
            KeyDownOutcome::PassThrough => Ok(false.into()),
            KeyDownOutcome::HandleUnhandledServerAction(action) => {
                if !has_active_comp_now && self.inner.try_borrow().is_ok_and(|st| {
                    st.composition.is_some() && !st.pure_ghost_composition
                }) {
                    // Cancel a revoked composition using the current host action. Never
                    // synthesize a commit from the cached preedit after a mode change.
                    apply(&action, ActionSource::Input);
                    return Ok(false.into());
                }
                if action.preedit.visible || action.poll_after_ms.is_some() {
                    KaeruTextService::ensure_popup(&self.inner, &comp_sink, target);
                }
                if matches!(action.state.mode, InputModeKind::Composing { .. }) {
                    KaeruTextService::update_poll_timer(&self.inner, &comp_sink, &action, target);
                } else {
                    KaeruTextService::show_english_prediction(
                        &self.inner,
                        context,
                        client_id_for_read,
                        &action,
                        target,
                    );
                }
                let (lb_opt, need_clear_ghost, client_id, synced_direct_mode) =
                    if let Ok(mut st) = self.inner.try_borrow_mut() {
                        let has_active_comp =
                            st.composition.is_some() && !st.pure_ghost_composition;
                        st.mode_kind = reconcile_poll_action(st.mode_kind, has_active_comp, &action);
                        if !has_active_comp {
                            st.direct_mode = action.state.direct_mode;
                        }
                        let cg = action.dismiss_ui && st.pure_ghost_composition;
                        (
                            st.langbar_handle.clone(),
                            cg,
                            st.client_id,
                            st.direct_mode,
                        )
                    } else {
                        (None, false, 0, direct_mode_now)
                    };
                if need_clear_ghost {
                    KaeruTextService::clear_pure_ghost_composition(&self.inner, context, client_id);
                }
                if !self
                    .inner
                    .try_borrow()
                    .is_ok_and(|st| st.accepts_ui(target))
                {
                    return Ok(false.into());
                }
                if let Some(ref lb) = lb_opt {
                    if let Ok(h) = lb.try_borrow() {
                        h.sync_direct_mode(synced_direct_mode);
                    }
                }
                Ok(false.into())
            }
        }
    }

    fn OnKeyUp(
        &self,
        _pic: Option<&ITfContext>,
        _wparam: WPARAM,
        _lparam: LPARAM,
    ) -> WinResult<BOOL> {
        Ok(false.into())
    }

    fn OnPreservedKey(&self, _pic: Option<&ITfContext>, _rguid: *const windows::core::GUID) -> WinResult<BOOL> {
        Ok(false.into())
    }
}

impl ITfCompositionSink_Impl for KaeruTextService_Impl {
    fn OnCompositionTerminated(
        &self,
        ecwrite: u32,
        pcomposition: Option<&ITfComposition>,
    ) -> WinResult<()> {
        let was_pure_ghost = if let Ok(mut st) = self.inner.try_borrow_mut() {
            if st.composition.as_ref() != pcomposition {
                return Ok(());
            }
            st.generation.change_context();
            let pg = st.pure_ghost_composition;
            st.pure_ghost_composition = false;
            st.composition = None;
            st.edits = EditQueue::default();
            st.last_preedit.clear();
            st.last_cursor_chars = 0;
            st.mode_kind = InputModeKind::Idle;
            st.ui.dismiss();
            let cid = st.context_id.clone();
            let sent = st
                .pipe
                .try_borrow_mut()
                .map(|mut pipe| {
                    pipe.send_fire_and_forget_if_connected(
                        &json!({"type": "reset", "context_id": cid}).to_string(),
                    )
                })
                .unwrap_or(false);
            st.pending_reset = next_pending_reset_after_notify(st.pending_reset, sent);
            pg
        } else {
            false
        };
        if was_pure_ghost {
            if let Some(comp) = pcomposition {
                unsafe {
                    if let Ok(range) = comp.GetRange() {
                        let _ = range.SetText(ecwrite, 0, &[]);
                    }
                }
            }
        }
        Ok(())
    }
}

unsafe fn query_caret_fallback_rect() -> Option<RECT> {
    let mut gti = GUITHREADINFO {
        cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
        ..Default::default()
    };
    if GetGUIThreadInfo(GetCurrentThreadId(), &mut gti).is_ok() && !gti.hwndCaret.0.is_null() {
        let mut tl = POINT {
            x: gti.rcCaret.left,
            y: gti.rcCaret.top,
        };
        let mut br = POINT {
            x: gti.rcCaret.right,
            y: gti.rcCaret.bottom,
        };
        if ClientToScreen(gti.hwndCaret, &mut tl).as_bool()
            && ClientToScreen(gti.hwndCaret, &mut br).as_bool()
        {
            return Some(RECT {
                left: tl.x,
                top: tl.y,
                right: br.x,
                bottom: br.y.max(tl.y + 20),
            });
        }
    }
    None
}

#[implement(ITfEditSession)]
struct ClearGhostEditSession {
    inner: Rc<RefCell<InnerState>>,
    context: ITfContext,
    _dll_guard: crate::DllObjectGuard,
}

impl ITfEditSession_Impl for ClearGhostEditSession_Impl {
    fn DoEditSession(&self, ec: u32) -> WinResult<()> {
        let _edit_guard = InternalEditGuard::new(&self.inner);
        let taken = if let Ok(mut st) = self.inner.try_borrow_mut() {
            if st.active_context.as_ref() != Some(&self.context) || !st.pure_ghost_composition {
                return Ok(());
            }
            st.last_preedit.clear();
            st.last_cursor_chars = 0;
            st.pure_ghost_composition = false;
            st.composition.take()
        } else {
            None
        };
        if let Some(comp) = taken {
            unsafe {
                if let Ok(range) = comp.GetRange() {
                    DisplayAttrAtoms::clear_range(&self.context, ec, &range);
                    let _ = range.SetText(ec, 0, &[]);
                }
                let _ = comp.EndComposition(ec);
            }
        }
        Ok(())
    }
}

// Use a fresh range for each commit, including chained Tab completions.
fn commit_range(context: &ITfContext, ec: u32, range: ITfRange, text: &[u16], verify: Option<&mut bool>) -> bool {
    unsafe {
        if range.SetText(ec, 0, text).is_err() {
            return false;
        }
        if let Some(verified) = verify {
            let mut observed = vec![0; text.len() + 1];
            let mut count = 0;
            *verified = range.GetText(ec, 0, &mut observed, &mut count).is_ok()
                && count as usize == text.len() && &observed[..text.len()] == text;
        }
        if range.Collapse(ec, TF_ANCHOR_END).is_err() {
            return false;
        }
        let mut sel = TF_SELECTION {
            range: std::mem::ManuallyDrop::new(Some(range)),
            style: TF_SELECTIONSTYLE { ase: TF_AE_NONE, fInterimChar: false.into() },
        };
        let selected = context.SetSelection(ec, std::slice::from_ref(&sel)).is_ok();
        std::mem::ManuallyDrop::drop(&mut sel.range);
        selected
    }
}

#[implement(ITfEditSession)]
struct KaeruEditSession {
    deferred: Rc<Cell<bool>>,
    inner: Rc<RefCell<InnerState>>,
    comp_sink: ITfCompositionSink,
    context: ITfContext,
    owner: EditGeneration,
    _dll_guard: crate::DllObjectGuard,
}

impl Drop for KaeruEditSession {
    fn drop(&mut self) {
        if let Ok(mut st) = self.inner.try_borrow_mut() {
            if st.edits.abandon(self.owner) {
                st.pending_reset = true;
            }
        }
    }
}

impl ITfEditSession_Impl for KaeruEditSession_Impl {
    fn DoEditSession(&self, ec: u32) -> WinResult<()> {
        loop {
            let next = self.inner.try_borrow_mut().ok().and_then(|mut st| st.edits.take(self.owner));
            let Some(edit) = next else { return Ok(()) };
            let deferred = self.deferred.get() || edit.generation != self.owner;
            self.apply(ec, edit, deferred)?;
        }
    }
}

impl KaeruEditSession_Impl {
    fn apply(&self, ec: u32, edit: PendingEdit, deferred: bool) -> WinResult<()> {
        let scope = if KaeruTextService::is_focused_win32_password_edit() {
            FieldScope::Sensitive
        } else {
            read_scope(&self.context, ec).unwrap_or(FieldScope::Sensitive)
        };
        if let Ok(mut st) = self.inner.try_borrow_mut() {
            if st.active_context.as_ref() != Some(&self.context) {
                return Ok(());
            }
            if st.scope != scope {
                st.replace_context(Some(&self.context));
                st.scope = scope;
                st.block_host_text = true;
                return Ok(());
            }
        }
        let commit = edit.action.delete_surrounding_chars > 0 || edit.action.commit_text.is_some();
        if !self
            .inner
            .try_borrow()
            .is_ok_and(|st| st.accepts(&self.context, edit.generation, commit))
        {
            return Ok(());
        }
        if deferred
            && ((commit && edit.action.commit_id.is_none())
                || !KaeruTextService::validate_deferred(&self.inner, &edit.action)
                || !self.inner.try_borrow().is_ok_and(|st| {
                    st.accepts(&self.context, edit.generation, commit)
                }))
        {
            return Ok(());
        }
        let _edit_guard = InternalEditGuard::new(&self.inner);
        // 1. Handle commit_text first (ends active composition with committed text or inserts at caret).
        //    Drop `RefMut` before calling `EndComposition` so re-entrant `OnCompositionTerminated`
        //    callbacks never collide with an active `RefCell` borrow.
        // 1. Handle atomic `delete_surrounding_chars` + `commit_text` (e.g. English typo replacement,
        //    Space auto-correct, 1-key Backspace undo, or Japanese retroactive fix) as well as normal commits.
        if commit {
            let mut applied = false;
            let mut verified = false;
            let utf16: Vec<u16> = edit.action
                .commit_text
                .as_deref()
                .unwrap_or("")
                .encode_utf16()
                .collect();
            let guard = if edit.action.delete_surrounding_chars > 0
                || edit.action.delete_expected_text.is_some()
            {
                let Some(expected) = edit.action.replacement_guard() else {
                    return Ok(());
                };
                Some(expected)
            } else {
                None
            };
            let taken_comp = if let Ok(mut st) = self.inner.try_borrow_mut() {
                if guard.is_some() && st.composition.is_some() {
                    return Ok(());
                }
                st.last_preedit.clear();
                st.composition.take()
            } else if guard.is_some() {
                return Ok(());
            } else {
                None
            };
            if let Some(comp) = taken_comp {
                unsafe {
                    if let Ok(range) = comp.GetRange() {
                        DisplayAttrAtoms::clear_range(&self.context, ec, &range);
                        applied = commit_range(&self.context, ec, range, &utf16, None);
                    }
                    applied &= comp.EndComposition(ec).is_ok();
                }
            } else if edit.action.delete_surrounding_chars > 0
                || (!utf16.is_empty() && !edit.only_if_composing)
            {
                unsafe {
                    let mut sels = [TF_SELECTION::default()];
                    let mut fetched = 0u32;
                    if self
                        .context
                        .GetSelection(ec, TF_DEFAULT_SELECTION, &mut sels, &mut fetched)
                        .is_ok()
                        && fetched > 0
                    {
                        if let Some(sel_range) = std::mem::ManuallyDrop::take(&mut sels[0].range) {
                            if let Some(expected) = guard {
                                if !sel_range.IsEmpty(ec).is_ok_and(|b| b.as_bool()) {
                                    return Ok(());
                                }
                                let shift = -(expected.len() as i32);
                                let mut shifted = 0i32;
                                if sel_range
                                    .ShiftStart(ec, shift, &mut shifted, std::ptr::null())
                                    .is_err()
                                    || shifted != shift
                                {
                                    return Ok(());
                                }
                                let mut buf = vec![0u16; expected.len()];
                                let mut got = 0u32;
                                if sel_range.GetText(ec, 0, &mut buf, &mut got).is_err()
                                    || got as usize != expected.len()
                                    || buf != expected
                                    || !self.inner.try_borrow().is_ok_and(|st| {
                                        st.accepts(&self.context, edit.generation, false)
                                    })
                                {
                                    return Ok(());
                                }
                            }
                            applied = commit_range(&self.context, ec, sel_range, &utf16, edit.action.delete_expected_text.as_ref().map(|_| &mut verified));
                        }
                    }
                }
            }
            if let Some(id) = edit.action.commit_id {
                if let Ok(st) = self.inner.try_borrow() {
                    if st.accepts(&self.context, edit.generation, true) {
                        if let Ok(mut pipe) = st.pipe.try_borrow_mut() {
                            pipe.send_fire_and_forget_if_connected(
                                &json!({
                                    "type":"applied", "context_id":st.context_id,
                                    "commit_id":id, "applied":applied, "replacement_verified":verified
                                })
                                .to_string(),
                            );
                        }
                    }
                }
            }
            if !applied {
                return Ok(());
            }
        }

        // A queued commit may still be due even when its accompanying preedit has been superseded.
        let can_render = || {
            self.inner.try_borrow().is_ok_and(|st| {
                edit.can_render(st.ui.focus.get())
                    && st.accepts(&self.context, edit.generation, false)
            })
        };
        if !can_render() {
            return Ok(());
        }
        // 2. Handle visible preedit (start or update inline composition + query screen caret RECT)
        if edit.action.preedit.visible && !edit.action.preedit.text.is_empty() {
            let is_pure_ghost = !edit.action.preedit.spans.is_empty()
                && edit.action.preedit.spans.iter().all(|s| s.ghost);
            if let Ok(mut st) = self.inner.try_borrow_mut() {
                st.pure_ghost_composition = is_pure_ghost;
            }
            let utf16: Vec<u16> = edit.action.preedit.text.encode_utf16().collect();
            let (existing_comp, last_preedit, last_cursor_chars, display_atoms) = {
                let Ok(st) = self.inner.try_borrow() else {
                    return Ok(());
                };
                (
                    st.composition.clone(),
                    st.last_preedit.clone(),
                    st.last_cursor_chars,
                    st.display_atoms,
                )
            };
            let had_comp = existing_comp.is_some();
            let text_changed = !had_comp || last_preedit != edit.action.preedit.text;
            let cursor_changed =
                text_changed || last_cursor_chars != edit.action.preedit.cursor_chars;
            let comp_opt = if let Some(c) = existing_comp {
                Some(c)
            } else {
                let mut started = None;
                unsafe {
                    let mut sels = [TF_SELECTION::default()];
                    let mut fetched = 0u32;
                    if self
                        .context
                        .GetSelection(ec, TF_DEFAULT_SELECTION, &mut sels, &mut fetched)
                        .is_ok()
                        && fetched > 0
                    {
                        if let Some(sel_range) = std::mem::ManuallyDrop::take(&mut sels[0].range) {
                            if let Ok(ctx_comp) = self.context.cast::<ITfContextComposition>() {
                                if let Ok(comp) =
                                    ctx_comp.StartComposition(ec, &sel_range, &self.comp_sink)
                                {
                                    started = Some(comp);
                                }
                            }
                        }
                    }
                }
                if let Some(ref c) = started {
                    if let Ok(mut st) = self.inner.try_borrow_mut() {
                        st.composition = Some(c.clone());
                    }
                }
                started
            };

            if let Some(ref comp) = comp_opt {
                let mut new_anchor: Option<RECT> = None;
                unsafe {
                    if let Ok(range) = comp.GetRange() {
                        if !can_render() {
                            return Ok(());
                        }
                        if text_changed {
                            let flags = if had_comp { TF_ST_CORRECTION } else { 0 };
                            let _ = range.SetText(ec, flags, &utf16);
                            if let Ok(mut st) = self.inner.try_borrow_mut() {
                                st.last_preedit.clone_from(&edit.action.preedit.text);
                                st.preedit_generation = edit.action.privacy_generation;
                            }
                        }
                        if cursor_changed {
                            if let Ok(mut st) = self.inner.try_borrow_mut() {
                                st.last_cursor_chars = edit.action.preedit.cursor_chars;
                            }
                            if let Ok(caret_range) = range.Clone() {
                                let total_chars = edit.action.preedit.text.chars().count();
                                let cur_chars = edit.action.preedit.cursor_chars as usize;
                                if cur_chars >= total_chars {
                                    let _ = caret_range.Collapse(ec, TF_ANCHOR_END);
                                } else {
                                    let utf16_off: i32 = edit.action
                                        .preedit
                                        .text
                                        .chars()
                                        .take(cur_chars)
                                        .map(|c| c.len_utf16() as i32)
                                        .sum();
                                    let _ = caret_range.Collapse(ec, TF_ANCHOR_START);
                                    if utf16_off > 0 {
                                        let mut shifted = 0i32;
                                        let _ = caret_range.ShiftStart(
                                            ec,
                                            utf16_off,
                                            &mut shifted,
                                            std::ptr::null(),
                                        );
                                        let _ = caret_range.Collapse(ec, TF_ANCHOR_START);
                                    }
                                }
                                let mut sel = TF_SELECTION {
                                    range: std::mem::ManuallyDrop::new(Some(caret_range)),
                                    style: TF_SELECTIONSTYLE {
                                        ase: TF_AE_NONE,
                                        fInterimChar: false.into(),
                                    },
                                };
                                let _ = self.context.SetSelection(ec, std::slice::from_ref(&sel));
                                std::mem::ManuallyDrop::drop(&mut sel.range);
                            }
                        }
                        // Apply native composition underlines (dotted while typing, bold solid on focused segment)
                        let is_converting = edit.action.state.mode == InputModeKind::Converting;
                        display_atoms.apply_to_range(
                            &self.context,
                            ec,
                            &range,
                            is_converting,
                            &edit.action.preedit.spans,
                        );
                        // Query screen coordinates of composition range for candidate popup anchoring,
                        // falling back to Win32 `GetGUIThreadInfo` caret rect when an app returns `TF_E_NOLAYOUT`.
                        if let Ok(view) = self.context.GetActiveView() {
                            let mut rc = RECT::default();
                            let mut clipped = BOOL::default();
                            if view.GetTextExt(ec, &range, &mut rc, &mut clipped).is_ok()
                                && (rc.left != 0 || rc.right != 0 || rc.top != 0 || rc.bottom != 0)
                            {
                                new_anchor = Some(rc);
                            }
                        }
                        if new_anchor.is_none() {
                            new_anchor = query_caret_fallback_rect();
                        }
                    }
                }
                if let Some(rc) = new_anchor {
                    if let Ok(mut st) = self.inner.try_borrow_mut() {
                        st.last_anchor = Some(rc);
                    }
                }
            }
        } else {
            let taken_comp = if let Ok(mut st) = self.inner.try_borrow_mut() {
                st.last_preedit.clear();
                st.pure_ghost_composition = false;
                st.composition.take()
            } else {
                None
            };
            if let Some(comp) = taken_comp {
                // Preedit hidden without commit -> cancel & clean up composition
                unsafe {
                    if let Ok(range) = comp.GetRange() {
                        DisplayAttrAtoms::clear_range(&self.context, ec, &range);
                        let _ = range.SetText(ec, 0, &[]);
                    }
                    let _ = comp.EndComposition(ec);
                }
            }
            // Refresh caret RECT when a post-commit popup (e.g. zero-query chip) is visible
            // without an active preedit so the chip floats under the new post-commit caret!
            if edit.action.lookup.visible && !edit.action.lookup.candidates.is_empty() {
                let mut new_anchor: Option<RECT> = None;
                unsafe {
                    if let Ok(view) = self.context.GetActiveView() {
                        let mut sels = [TF_SELECTION::default()];
                        let mut fetched = 0u32;
                        if self
                            .context
                            .GetSelection(ec, TF_DEFAULT_SELECTION, &mut sels, &mut fetched)
                            .is_ok()
                            && fetched > 0
                        {
                            if let Some(sel_range) = std::mem::ManuallyDrop::take(&mut sels[0].range)
                            {
                                let mut rc = RECT::default();
                                let mut clipped = BOOL::default();
                                if view.GetTextExt(ec, &sel_range, &mut rc, &mut clipped).is_ok()
                                    && (rc.left != 0
                                        || rc.right != 0
                                        || rc.top != 0
                                        || rc.bottom != 0)
                                {
                                    new_anchor = Some(rc);
                                }
                            }
                        }
                    }
                    if new_anchor.is_none() {
                        new_anchor = query_caret_fallback_rect();
                    }
                }
                if let Some(rc) = new_anchor {
                    if let Ok(mut st) = self.inner.try_borrow_mut() {
                        st.last_anchor = Some(rc);
                    }
                }
            }
        }

        Ok(())
    }
}

/// Lightweight read-only `ITfEditSession` querying the current caret screen RECT for floating
/// direct-mode English inline ghosts without disturbing the host document.
#[implement(ITfEditSession)]
struct ReadCaretRectSession {
    context: ITfContext,
    out: Rc<RefCell<Option<RECT>>>,
    _dll_guard: crate::DllObjectGuard,
}

impl ITfEditSession_Impl for ReadCaretRectSession_Impl {
    fn DoEditSession(&self, ec: u32) -> WinResult<()> {
        unsafe {
            if let Ok(view) = self.context.GetActiveView() {
                let mut sels = [TF_SELECTION::default()];
                let mut fetched = 0u32;
                if self
                    .context
                    .GetSelection(ec, TF_DEFAULT_SELECTION, &mut sels, &mut fetched)
                    .is_ok()
                    && fetched > 0
                {
                    if let Some(sel_range) = std::mem::ManuallyDrop::take(&mut sels[0].range) {
                        let mut rc = RECT::default();
                        let mut clipped = BOOL::default();
                        if view.GetTextExt(ec, &sel_range, &mut rc, &mut clipped).is_ok()
                            && (rc.left != 0 || rc.right != 0 || rc.top != 0 || rc.bottom != 0)
                        {
                            *self.out.borrow_mut() = Some(rc);
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

/// Lightweight read-only `ITfEditSession` reading up to 128 UTF-16 code units before the caret
/// and 64 UTF-16 code units after the caret so Windows apps supply `left_context` and `right_context`!
#[implement(ITfEditSession)]
struct ReadSurroundingSession {
    context: ITfContext,
    out: Rc<RefCell<Option<(String, String)>>>,
    _dll_guard: crate::DllObjectGuard,
}

impl ITfEditSession_Impl for ReadSurroundingSession_Impl {
    fn DoEditSession(&self, ec: u32) -> WinResult<()> {
        if read_scope(&self.context, ec)? != FieldScope::Normal {
            return Ok(());
        }
        unsafe {
            let mut sels = [TF_SELECTION::default()];
            let mut fetched = 0u32;
            if self
                .context
                .GetSelection(ec, TF_DEFAULT_SELECTION, &mut sels, &mut fetched)
                .is_ok()
                && fetched > 0
            {
                if let Some(sel_range) = std::mem::ManuallyDrop::take(&mut sels[0].range) {
                    let mut left = String::new();
                    let mut right = String::new();
                    let mut got_any = false;
                    if let Ok(r) = sel_range.Clone() {
                        if r.Collapse(ec, TF_ANCHOR_START).is_ok() {
                            let mut shifted = 0i32;
                            let _ = r.ShiftStart(ec, -128, &mut shifted, std::ptr::null());
                            let mut buf = [0u16; 128];
                            let mut got = 0u32;
                            if r.GetText(ec, 0, &mut buf, &mut got).is_ok() {
                                left = String::from_utf16_lossy(&buf[..got as usize]);
                                got_any = true;
                            }
                        }
                    }
                    if let Ok(r) = sel_range.Clone() {
                        if r.Collapse(ec, TF_ANCHOR_END).is_ok() {
                            let mut shifted = 0i32;
                            let _ = r.ShiftEnd(ec, 64, &mut shifted, std::ptr::null());
                            let mut buf = [0u16; 64];
                            let mut got = 0u32;
                            if r.GetText(ec, 0, &mut buf, &mut got).is_ok() {
                                right = String::from_utf16_lossy(&buf[..got as usize]);
                                got_any = true;
                            }
                        }
                    }
                    if got_any {
                        *self.out.borrow_mut() = Some((left, right));
                    }
                }
            }
        }
        Ok(())
    }
}

// Inspect only the current selection. A failed query cannot authorize the document.
fn read_scope(context: &ITfContext, ec: u32) -> WinResult<FieldScope> {
    unsafe {
        if KaeruTextService::is_focused_win32_password_edit() {
            return Ok(FieldScope::Sensitive);
        }
        let mut sels = [TF_SELECTION::default()];
        let mut fetched = 0;
        context.GetSelection(ec, TF_DEFAULT_SELECTION, &mut sels, &mut fetched)?;
        let Some(range) = std::mem::ManuallyDrop::take(&mut sels[0].range).filter(|_| fetched == 1)
        else {
            return Ok(FieldScope::Sensitive);
        };
        let value = context
            .GetAppProperty(&GUID_PROP_INPUTSCOPE)?
            .GetValue(ec, &range)?;
        if value.is_empty() {
            return Ok(FieldScope::Normal);
        }
        let scope = IUnknown::try_from(&value)?.cast::<ITfInputScope>()?;
        let mut ptr = std::ptr::null_mut();
        let mut count = 0;
        scope.GetInputScopes(&mut ptr, &mut count)?;
        let result = if count == 0 {
            FieldScope::Normal
        } else if ptr.is_null() {
            FieldScope::Sensitive
        } else {
            FieldScope::classify(std::slice::from_raw_parts(ptr, count as usize))
        };
        CoTaskMemFree(Some(ptr.cast()));
        Ok(result)
    }
}

#[implement(ITfEditSession)]
struct ReadInputScopeSession {
    context: ITfContext,
    out: Rc<Cell<FieldScope>>,
    _dll_guard: crate::DllObjectGuard,
}

impl ITfEditSession_Impl for ReadInputScopeSession_Impl {
    fn DoEditSession(&self, ec: u32) -> WinResult<()> {
        self.out.set(read_scope(&self.context, ec)?);
        Ok(())
    }
}

/// Lightweight read-only `ITfEditSession` reading currently selected text for `Henkan` reconversion.
#[implement(ITfEditSession)]
struct ReadSelectionSession {
    context: ITfContext,
    out: Rc<RefCell<Option<String>>>,
    _dll_guard: crate::DllObjectGuard,
}

impl ITfEditSession_Impl for ReadSelectionSession_Impl {
    fn DoEditSession(&self, ec: u32) -> WinResult<()> {
        if read_scope(&self.context, ec)? != FieldScope::Normal {
            return Ok(());
        }
        unsafe {
            let mut sels = [TF_SELECTION::default()];
            let mut fetched = 0u32;
            if self
                .context
                .GetSelection(ec, TF_DEFAULT_SELECTION, &mut sels, &mut fetched)
                .is_ok()
                && fetched > 0
            {
                if let Some(sel_range) = std::mem::ManuallyDrop::take(&mut sels[0].range) {
                    let mut buf = [0u16; 128];
                    let mut got = 0u32;
                    if sel_range.GetText(ec, 0, &mut buf, &mut got).is_ok() && got > 0 {
                        let text = String::from_utf16_lossy(&buf[..got as usize]);
                        *self.out.borrow_mut() = Some(text);
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_and_thread_sinks_discard_only_kaerus_pending_predictions() {
        let service = KaeruTextService::new();
        let ui = Rc::clone(&service.ui);
        let inner = Rc::clone(&service.inner);
        let tip: IUnknown = service.into();
        let _during_edit = inner.borrow_mut();
        let profile: ITfActiveLanguageProfileNotifySink = tip.cast().expect("missing profile sink");
        let thread: ITfThreadFocusSink = tip.cast().expect("missing thread focus sink");
        let (_, reply) = std::sync::mpsc::channel();
        ui.english_reply.replace(Some(reply));
        unsafe {
            profile
                .OnActivated(&CLSID_KAERU_TSF, &GUID_KAERU_PROFILE, true)
                .unwrap();
            thread.OnSetThreadFocus().unwrap();
            profile
                .OnActivated(std::ptr::null(), std::ptr::null(), false)
                .unwrap();
            profile
                .OnActivated(&GUID::zeroed(), &GUID_KAERU_PROFILE, false)
                .unwrap();
            profile
                .OnActivated(&CLSID_KAERU_TSF, &GUID::zeroed(), false)
                .unwrap();
            assert!(
                ui.english_reply.borrow().is_some(),
                "unrelated notification dropped a prediction"
            );
            profile
                .OnActivated(&CLSID_KAERU_TSF, &GUID_KAERU_PROFILE, false)
                .unwrap();
            assert!(
                ui.english_reply.borrow().is_none(),
                "profile loss kept a prediction"
            );
            profile
                .OnActivated(&CLSID_KAERU_TSF, &GUID_KAERU_PROFILE, true)
                .unwrap();
            let (_, reply) = std::sync::mpsc::channel();
            ui.english_reply.replace(Some(reply));
            thread.OnKillThreadFocus().unwrap();
            assert!(
                ui.english_reply.borrow().is_none(),
                "thread focus loss kept a prediction"
            );
        }
    }

    #[test]
    fn direct_mode_without_a_visible_completion_leaves_typing_and_tab_to_windows() {
        let service = KaeruTextService::new();
        service.inner.borrow_mut().direct_mode = true;
        let sink: windows::Win32::UI::TextServices::ITfKeyEventSink = service.into();
        for vk in [0x41, 0x42, 0x31, 0x20, 0x09, 0x09] {
            let eaten = unsafe { sink.OnTestKeyDown(None, WPARAM(vk), LPARAM(0)) }.unwrap();
            assert!(!eaten.as_bool(), "Direct mode consumed VK {vk:#x} without a suggestion");
        }
    }
}

#[cfg(test)]
#[test]
fn sensitive_input_scope_wins_over_private_in_any_position() {
    assert_eq!(FieldScope::classify(&[]), FieldScope::Normal);
    assert_eq!(FieldScope::classify(&[IS_PRIVATE]), FieldScope::Private);
    for secret in [
        IS_PASSWORD,
        IS_NUMERIC_PASSWORD,
        IS_NUMERIC_PIN,
        IS_ALPHANUMERIC_PIN,
        IS_ALPHANUMERIC_PIN_SET,
    ] {
        assert_eq!(
            FieldScope::classify(&[IS_PRIVATE, secret]),
            FieldScope::Sensitive
        );
        assert_eq!(
            FieldScope::classify(&[secret, IS_PRIVATE]),
            FieldScope::Sensitive
        );
    }
}
