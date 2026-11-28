//! Core Windows TSF COM Text Service (`KaeruTextService`) + `ITfEditSession` implementation.
//!
//! - Uses `kaeru_engine::InputKeyFsm::decide` locally inside `OnTestKeyDown` for `<1µs`, zero-IPC
//!   key acceptance decisions.
//! - Talks to `kaeru-ime.exe tsf-server` over `\\.\pipe\kaeru-ime-v2` on `OnKeyDown` / `OnSetFocus` / `WM_TIMER`.
//! - Applies inline `preedit` & `commit_text` via `ITfContextComposition` + `ITfInsertAtSelection`.
use crate::display_attr::{
    enum_display_attributes, get_display_attribute_info, DisplayAttrAtoms,
};
use crate::keys::translate_win32_key;
use crate::langbar::{launch_kaeru_settings, KaeruLangBarButton, LangBarStateHandle};
use crate::pipe_client::{IbusAction, PipeClient};
use crate::popup::CandidatePopup;
use crate::registration::CLSID_KAERU_TSF;
use kaeru_engine::{ImeKey, ImeModifiers, InputCommand, InputKeyFsm, InputModeKind};
use serde_json::json;
use std::cell::RefCell;
use std::rc::Rc;
use windows::core::{implement, BSTR, GUID, IUnknown, Interface, Result as WinResult};
use windows::Win32::Foundation::{
    BOOL, E_FAIL, E_INVALIDARG, E_NOINTERFACE, HWND, LPARAM, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
use windows::Win32::UI::WindowsAndMessaging::{GetGUIThreadInfo, GUITHREADINFO};
use windows::Win32::UI::TextServices::{
    IEnumTfDisplayAttributeInfo, ITfComposition, ITfCompositionSink, ITfCompositionSink_Impl,
    ITfContext, ITfContextComposition, ITfDisplayAttributeInfo, ITfDisplayAttributeProvider,
    ITfDisplayAttributeProvider_Impl, ITfDocumentMgr, ITfEditSession, ITfEditSession_Impl,
    ITfFnConfigure, ITfFnConfigure_Impl, ITfFunctionProvider, ITfFunctionProvider_Impl,
    ITfFunction_Impl, ITfInsertAtSelection, ITfKeyEventSink, ITfKeyEventSink_Impl,
    ITfKeystrokeMgr, ITfLangBarItem, ITfLangBarItemMgr, ITfSource, ITfTextInputProcessor,
    ITfTextInputProcessorEx, ITfTextInputProcessorEx_Impl, ITfTextInputProcessor_Impl,
    ITfThreadMgr, ITfThreadMgrEventSink, ITfThreadMgrEventSink_Impl, TF_AE_NONE, TF_ANCHOR_END,
    TF_ANCHOR_START, TF_DEFAULT_SELECTION, TF_ES_ASYNCDONTCARE, TF_ES_READ, TF_ES_READWRITE,
    TF_ES_SYNC, TF_IAS_NOQUERY, TF_INVALID_COOKIE, TF_SELECTION, TF_SELECTIONSTYLE,
    TF_ST_CORRECTION,
};

struct InnerState {
    thread_mgr: Option<ITfThreadMgr>,
    client_id: u32,
    thread_mgr_sink_cookie: u32,
    active_context: Option<ITfContext>,
    composition: Option<ITfComposition>,
    context_id: String,
    pipe: PipeClient,
    popup: Option<CandidatePopup>,
    langbar_item: Option<ITfLangBarItem>,
    langbar_handle: Option<Rc<RefCell<LangBarStateHandle>>>,
    display_atoms: DisplayAttrAtoms,
    /// Cached mode state for zero-IPC `<1µs` `OnTestKeyDown` decisions via `InputKeyFsm`
    mode_kind: InputModeKind,
    direct_mode: bool,
    last_preedit: String,
    last_anchor: Option<RECT>,
}

impl Default for InnerState {
    fn default() -> Self {
        let pid = unsafe { GetCurrentProcessId() };
        let tid = unsafe { GetCurrentThreadId() };
        Self {
            thread_mgr: None,
            client_id: 0,
            thread_mgr_sink_cookie: TF_INVALID_COOKIE,
            active_context: None,
            composition: None,
            context_id: format!("win-{pid}-{tid}"),
            pipe: PipeClient::default(),
            popup: None,
            langbar_item: None,
            langbar_handle: None,
            display_atoms: DisplayAttrAtoms::default(),
            mode_kind: InputModeKind::Idle,
            direct_mode: false,
            last_preedit: String::new(),
            last_anchor: None,
        }
    }
}

#[implement(
    ITfTextInputProcessor,
    ITfTextInputProcessorEx,
    ITfThreadMgrEventSink,
    ITfKeyEventSink,
    ITfCompositionSink,
    ITfFunctionProvider,
    ITfFnConfigure,
    ITfDisplayAttributeProvider
)]
pub struct KaeruTextService {
    inner: Rc<RefCell<InnerState>>,
}

impl Default for KaeruTextService {
    fn default() -> Self {
        Self::new()
    }
}

impl KaeruTextService {
    pub fn new() -> Self {
        Self {
            inner: Rc::new(RefCell::new(InnerState::default())),
        }
    }

    fn apply_action_with_context(
        inner: &Rc<RefCell<InnerState>>,
        comp_sink: &ITfCompositionSink,
        context: &ITfContext,
        action: &IbusAction,
    ) {
        let (client_id, langbar_handle, direct_mode) = {
            let Ok(mut st) = inner.try_borrow_mut() else {
                return;
            };
            // Single source of truth: accept authoritative `InputStateSync` directly from the
            // shared core bridge (zero client-side mode guessing or Linux/Windows drift!).
            st.mode_kind = action.state.mode;
            st.direct_mode = action.state.direct_mode;
            (st.client_id, st.langbar_handle.clone(), st.direct_mode)
        };
        if let Some(ref lb) = langbar_handle {
            if let Ok(h) = lb.try_borrow() {
                h.sync_direct_mode(direct_mode);
            }
        }

        // Run synchronous ITfEditSession to commit text / update inline composition / query caret RECT
        let session: ITfEditSession = KaeruEditSession {
            inner: Rc::clone(inner),
            comp_sink: comp_sink.clone(),
            context: context.clone(),
            action: action.clone(),
        }
        .into();

        unsafe {
            if context
                .RequestEditSession(client_id, &session, TF_ES_SYNC | TF_ES_READWRITE)
                .is_err()
            {
                let _ = context.RequestEditSession(
                    client_id,
                    &session,
                    TF_ES_ASYNCDONTCARE | TF_ES_READWRITE,
                );
            }
        }

        // Update candidate popup & poll timer
        if let Ok(st) = inner.try_borrow() {
            if let Some(ref popup) = st.popup {
                popup.update(&action.lookup, st.last_anchor);
                popup.set_poll_timer(action.poll_after_ms);
            }
        }
    }

    fn dispatch_pipe_cmd(
        inner: &Rc<RefCell<InnerState>>,
        comp_sink: &ITfCompositionSink,
        payload: serde_json::Value,
    ) {
        let (ctx_opt, act_opt, lb_opt) = {
            let Ok(mut st) = inner.try_borrow_mut() else {
                return;
            };
            let act = st.pipe.send_request(&payload.to_string());
            if let Some(ref a) = act {
                st.mode_kind = a.state.mode;
                st.direct_mode = a.state.direct_mode;
            }
            (st.active_context.clone(), act, st.langbar_handle.clone())
        };
        if let Some(ref act) = act_opt {
            if let Some(ref lb) = lb_opt {
                if let Ok(h) = lb.try_borrow() {
                    h.sync_direct_mode(act.state.direct_mode);
                }
            }
        }
        if let (Some(context), Some(act)) = (ctx_opt, act_opt) {
            if act.handled {
                Self::apply_action_with_context(inner, comp_sink, &context, &act);
            } else if let Ok(st) = inner.try_borrow() {
                // CRITICAL: `IbusBridge::poll()` returns `empty_action(..., handled=false, None)`
                // when live conversion / prediction has no change — NEVER wipe the active preedit
                // on a no-op poll! Only update/clear the poll timer.
                if let Some(ref popup) = st.popup {
                    popup.set_poll_timer(act.poll_after_ms);
                }
            }
        }
    }

    fn activate_impl(&self, ptim: Option<&ITfThreadMgr>, tid: u32) -> WinResult<()> {
        let Some(thread_mgr) = ptim else {
            return Err(E_FAIL.into());
        };
        let sink_unk: IUnknown = unsafe { self.cast()? };
        let comp_sink: ITfCompositionSink = unsafe { self.cast()? };

        // Advise ITfThreadMgrEventSink
        let tm_source: ITfSource = thread_mgr.cast()?;
        let tm_cookie = unsafe { tm_source.AdviseSink(&ITfThreadMgrEventSink::IID, &sink_unk)? };

        // Advise ITfKeyEventSink
        let key_mgr: ITfKeystrokeMgr = thread_mgr.cast()?;
        let key_sink: ITfKeyEventSink = unsafe { self.cast()? };
        unsafe {
            key_mgr.AdviseKeyEventSink(tid, &key_sink, true)?;
        }

        // Create floating candidate popup + poll timer callbacks
        let inner_poll = Rc::clone(&self.inner);
        let sink_poll = comp_sink.clone();
        let inner_click = Rc::clone(&self.inner);
        let sink_click = comp_sink.clone();
        let inner_page = Rc::clone(&self.inner);
        let sink_page = comp_sink.clone();

        let popup = CandidatePopup::create(
            Box::new(move || {
                let cid = inner_poll
                    .try_borrow()
                    .map(|s| s.context_id.clone())
                    .unwrap_or_default();
                Self::dispatch_pipe_cmd(
                    &inner_poll,
                    &sink_poll,
                    json!({"type": "poll", "context_id": cid}),
                );
            }),
            Box::new(move |idx| {
                let cid = inner_click
                    .try_borrow()
                    .map(|s| s.context_id.clone())
                    .unwrap_or_default();
                Self::dispatch_pipe_cmd(
                    &inner_click,
                    &sink_click,
                    json!({"type": "candidate_clicked", "context_id": cid, "index": idx}),
                );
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
        );

        // Register Windows 11 taskbar IME indicator (`あ`/`A` + right-click "Kaeru IME 設定...")
        let inner_set = Rc::clone(&self.inner);
        let sink_set = comp_sink.clone();
        let inner_tog = Rc::clone(&self.inner);
        let sink_tog = comp_sink.clone();
        let (lb_item, lb_handle) = KaeruLangBarButton::create(
            false,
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
        let registered_lb = if let Ok(lb_mgr) = thread_mgr.cast::<ITfLangBarItemMgr>() {
            unsafe { lb_mgr.AddItem(&lb_item).ok().map(|()| lb_item) }
        } else {
            None
        };

        let focused_ctx = unsafe {
            thread_mgr
                .GetFocus()
                .ok()
                .and_then(|dm| dm.GetTop().ok())
        };

        let atoms = DisplayAttrAtoms::register();
        let mut synced_direct = false;
        if let Ok(mut st) = self.inner.try_borrow_mut() {
            st.thread_mgr = Some(thread_mgr.clone());
            st.client_id = tid;
            st.thread_mgr_sink_cookie = tm_cookie;
            st.active_context = focused_ctx;
            st.popup = popup;
            st.langbar_item = registered_lb;
            st.langbar_handle = Some(Rc::clone(&lb_handle));
            st.display_atoms = atoms;
            let cid = st.context_id.clone();
            if let Some(act) = st
                .pipe
                .send_request(&json!({"type": "focus_in", "context_id": cid}).to_string())
            {
                st.mode_kind = act.state.mode;
                st.direct_mode = act.state.direct_mode;
                synced_direct = act.state.direct_mode;
            }
        }
        if let Ok(h) = lb_handle.try_borrow() {
            h.sync_direct_mode(synced_direct);
        }
        Ok(())
    }
}

impl ITfTextInputProcessor_Impl for KaeruTextService_Impl {
    fn Activate(&self, ptim: Option<&ITfThreadMgr>, tid: u32) -> WinResult<()> {
        self.activate_impl(ptim, tid)
    }

    fn Deactivate(&self) -> WinResult<()> {
        if let Ok(mut st) = self.inner.try_borrow_mut() {
            let cid = st.context_id.clone();
            let _ = st
                .pipe
                .send_request(&json!({"type": "focus_out", "context_id": cid}).to_string());
            if let Some(ref popup) = st.popup {
                popup.set_poll_timer(None);
                popup.hide();
            }
            st.popup = None;
            st.composition = None;
            st.last_preedit.clear();
            st.active_context = None;
            st.mode_kind = InputModeKind::Idle;

            if let Some(tm) = st.thread_mgr.take() {
                if let Some(lb_item) = st.langbar_item.take() {
                    if let Ok(lb_mgr) = tm.cast::<ITfLangBarItemMgr>() {
                        unsafe {
                            let _ = lb_mgr.RemoveItem(&lb_item);
                        }
                    }
                }
                st.langbar_handle = None;
                if st.thread_mgr_sink_cookie != TF_INVALID_COOKIE {
                    if let Ok(src) = tm.cast::<ITfSource>() {
                        unsafe {
                            let _ = src.UnadviseSink(st.thread_mgr_sink_cookie);
                        }
                    }
                    st.thread_mgr_sink_cookie = TF_INVALID_COOKIE;
                }
                if let Ok(km) = tm.cast::<ITfKeystrokeMgr>() {
                    unsafe {
                        let _ = km.UnadviseKeyEventSink(st.client_id);
                    }
                }
            }
            st.pipe.disconnect();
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
        launch_kaeru_settings();
        Ok(())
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
    fn ActivateEx(&self, ptim: Option<&ITfThreadMgr>, tid: u32, _dwflags: u32) -> WinResult<()> {
        self.activate_impl(ptim, tid)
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
        let new_ctx = pdimfocus.and_then(|dm| unsafe { dm.GetTop().ok() });
        if let Ok(mut st) = self.inner.try_borrow_mut() {
            st.active_context = new_ctx.clone();
            st.composition = None;
            st.last_preedit.clear();
            st.mode_kind = InputModeKind::Idle;
            if let Some(ref popup) = st.popup {
                popup.set_poll_timer(None);
                popup.hide();
            }
            let cid = st.context_id.clone();
            let ev = if new_ctx.is_some() {
                "focus_in"
            } else {
                "focus_out"
            };
            if let Some(act) = st
                .pipe
                .send_request(&json!({"type": ev, "context_id": cid}).to_string())
            {
                st.mode_kind = act.state.mode;
                st.direct_mode = act.state.direct_mode;
            }
        }
        Ok(())
    }
    fn OnPushContext(&self, pic: Option<&ITfContext>) -> WinResult<()> {
        if let Ok(mut st) = self.inner.try_borrow_mut() {
            st.active_context = pic.cloned();
        }
        Ok(())
    }
    fn OnPopContext(&self, _pic: Option<&ITfContext>) -> WinResult<()> {
        Ok(())
    }
}

impl ITfKeyEventSink_Impl for KaeruTextService_Impl {
    fn OnSetFocus(&self, _fforeground: BOOL) -> WinResult<()> {
        Ok(())
    }

    fn OnTestKeyDown(
        &self,
        _pic: Option<&ITfContext>,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> WinResult<BOOL> {
        let (key, mods) = translate_win32_key(wparam.0, lparam.0);
        let Ok(mut st) = self.inner.try_borrow_mut() else {
            return Ok(false.into());
        };
        // Fast `<1µs` zero-IPC key acceptance query using the shared core `InputKeyFsm`
        // against the server's last authoritative `InputStateSync`.
        let cmd = InputKeyFsm::decide(
            st.mode_kind,
            key,
            mods,
            st.direct_mode,
            false,
            true,
        );
        match cmd {
            InputCommand::PassThrough { clear_idle_context } => {
                if clear_idle_context && st.pipe.is_server_reachable() {
                    let cid = st.context_id.clone();
                    if let Some(act) = st.pipe.send_request(
                        &json!({
                            "type": "ime_key_event",
                            "context_id": cid,
                            "key": key,
                            "mods": mods,
                        })
                        .to_string(),
                    ) {
                        st.mode_kind = act.state.mode;
                        st.direct_mode = act.state.direct_mode;
                    }
                }
                Ok(false.into())
            }
            _ => {
                // If server is not running, pass keys straight through so user can always type ASCII!
                if !st.pipe.is_server_reachable() {
                    return Ok(false.into());
                }
                Ok(true.into())
            }
        }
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
        let (key, mods) = translate_win32_key(wparam.0, lparam.0);
        let comp_sink: ITfCompositionSink = unsafe { self.cast()? };

        // OS responsibility #1: read surrounding text (`left_context`, up to 128 UTF-16 units)
        // from the focused Windows app when starting a new composition from `Idle`.
        let (is_idle_start, client_id_for_read) = self
            .inner
            .try_borrow()
            .map(|st| (st.mode_kind == InputModeKind::Idle, st.client_id))
            .unwrap_or((false, 0));
        if is_idle_start {
            let captured = Rc::new(RefCell::new(None::<String>));
            let reader: ITfEditSession = ReadSurroundingSession {
                context: context.clone(),
                out: Rc::clone(&captured),
            }
            .into();
            unsafe {
                let _ =
                    context.RequestEditSession(client_id_for_read, &reader, TF_ES_SYNC | TF_ES_READ);
            }
            let before_opt = captured.borrow_mut().take();
            if let Some(before) = before_opt {
                let char_len = before.chars().count() as u32;
                if let Ok(mut st) = self.inner.try_borrow_mut() {
                    let cid = st.context_id.clone();
                    let _ = st.pipe.send_request(
                        &json!({
                            "type": "set_surrounding_text",
                            "context_id": cid,
                            "text": before,
                            "cursor_pos": char_len,
                        })
                        .to_string(),
                    );
                }
            }
        }

        // OS responsibility #2: forward OS-agnostic `(ImeKey, ImeModifiers)` to the shared FSM
        // core; all state transitions and mode toggles happen exclusively inside the FSM!
        let act_opt = {
            let Ok(mut st) = self.inner.try_borrow_mut() else {
                return Ok(false.into());
            };
            st.active_context = Some(context.clone());
            let cid = st.context_id.clone();
            st.pipe.send_request(
                &json!({
                    "type": "ime_key_event",
                    "context_id": cid,
                    "key": key,
                    "mods": mods,
                })
                .to_string(),
            )
        };

        let Some(action) = act_opt else {
            return Ok(false.into());
        };
        // OS responsibility #3: sync authoritative FSM state & render preedit/commit/popup.
        if action.handled {
            KaeruTextService::apply_action_with_context(&self.inner, &comp_sink, context, &action);
            Ok(true.into())
        } else {
            if let Ok(mut st) = self.inner.try_borrow_mut() {
                st.mode_kind = action.state.mode;
                st.direct_mode = action.state.direct_mode;
            }
            Ok(false.into())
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
        _ecwrite: u32,
        _pcomposition: Option<&ITfComposition>,
    ) -> WinResult<()> {
        if let Ok(mut st) = self.inner.try_borrow_mut() {
            st.composition = None;
            st.last_preedit.clear();
            st.mode_kind = InputModeKind::Idle;
            if let Some(ref popup) = st.popup {
                popup.set_poll_timer(None);
                popup.hide();
            }
            let cid = st.context_id.clone();
            let _ = st
                .pipe
                .send_request(&json!({"type": "reset", "context_id": cid}).to_string());
        }
        Ok(())
    }
}

#[implement(ITfEditSession)]
struct KaeruEditSession {
    inner: Rc<RefCell<InnerState>>,
    comp_sink: ITfCompositionSink,
    context: ITfContext,
    action: IbusAction,
}

impl ITfEditSession_Impl for KaeruEditSession_Impl {
    fn DoEditSession(&self, ec: u32) -> WinResult<()> {
        let Ok(mut st) = self.inner.try_borrow_mut() else {
            return Ok(());
        };

        // 1. Handle commit_text first (ends active composition with committed text or inserts at caret)
        if let Some(ref commit_str) = self.action.commit_text {
            let utf16: Vec<u16> = commit_str.encode_utf16().collect();
            st.last_preedit.clear();
            if let Some(comp) = st.composition.take() {
                unsafe {
                    if let Ok(range) = comp.GetRange() {
                        DisplayAttrAtoms::clear_range(&self.context, ec, &range);
                        let _ = range.SetText(ec, 0, &utf16);
                        let _ = range.Collapse(ec, TF_ANCHOR_END);
                        let mut sel = TF_SELECTION {
                            range: std::mem::ManuallyDrop::new(Some(range)),
                            style: TF_SELECTIONSTYLE {
                                ase: TF_AE_NONE,
                                fInterimChar: false.into(),
                            },
                        };
                        let _ = self.context.SetSelection(ec, std::slice::from_ref(&sel));
                        std::mem::ManuallyDrop::drop(&mut sel.range);
                    }
                    let _ = comp.EndComposition(ec);
                }
            } else if !utf16.is_empty() {
                if let Ok(insert) = self.context.cast::<ITfInsertAtSelection>() {
                    unsafe {
                        let _ = insert.InsertTextAtSelection(ec, TF_IAS_NOQUERY, &utf16);
                    }
                }
            }
        }

        // 2. Handle visible preedit (start or update inline composition + query screen caret RECT)
        if self.action.preedit.visible && !self.action.preedit.text.is_empty() {
            let utf16: Vec<u16> = self.action.preedit.text.encode_utf16().collect();
            let had_comp = st.composition.is_some();
            let text_changed = !had_comp || st.last_preedit != self.action.preedit.text;
            unsafe {
                if !had_comp {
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
                                    st.composition = Some(comp);
                                }
                            }
                        }
                    }
                }

                if let Some(ref comp) = st.composition {
                    if let Ok(range) = comp.GetRange() {
                        if text_changed {
                            let flags = if had_comp { TF_ST_CORRECTION } else { 0 };
                            let _ = range.SetText(ec, flags, &utf16);
                            st.last_preedit.clone_from(&self.action.preedit.text);
                            // Position caret at end of preedit
                            if let Ok(caret_range) = range.Clone() {
                                let _ = caret_range.Collapse(ec, TF_ANCHOR_END);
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
                        let is_converting = self.action.state.mode == InputModeKind::Converting;
                        st.display_atoms.apply_to_range(
                            &self.context,
                            ec,
                            &range,
                            is_converting,
                            &self.action.preedit.spans,
                        );
                        // Query screen coordinates of composition range for candidate popup anchoring,
                        // falling back to Win32 `GetGUIThreadInfo` caret rect when an app returns `TF_E_NOLAYOUT`.
                        let mut got_anchor = false;
                        if let Ok(view) = self.context.GetActiveView() {
                            let mut rc = RECT::default();
                            let mut clipped = BOOL::default();
                            if view.GetTextExt(ec, &range, &mut rc, &mut clipped).is_ok()
                                && (rc.left != 0 || rc.right != 0 || rc.top != 0 || rc.bottom != 0)
                            {
                                st.last_anchor = Some(rc);
                                got_anchor = true;
                            }
                        }
                        if !got_anchor {
                            let mut gti = GUITHREADINFO {
                                cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
                                ..Default::default()
                            };
                            if GetGUIThreadInfo(GetCurrentThreadId(), &mut gti).is_ok()
                                && !gti.hwndCaret.0.is_null()
                            {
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
                                    st.last_anchor = Some(RECT {
                                        left: tl.x,
                                        top: tl.y,
                                        right: br.x,
                                        bottom: br.y.max(tl.y + 20),
                                    });
                                }
                            }
                        }
                    }
                }
            }
        } else if let Some(comp) = st.composition.take() {
            // Preedit hidden without commit -> cancel & clean up composition
            st.last_preedit.clear();
            unsafe {
                if let Ok(range) = comp.GetRange() {
                    let _ = range.SetText(ec, 0, &[]);
                }
                let _ = comp.EndComposition(ec);
            }
        }

        Ok(())
    }
}

/// Lightweight read-only `ITfEditSession` reading up to 128 UTF-16 code units before the caret
/// so Windows apps (Notepad, Chrome, VS Code, etc.) supply accurate `left_context`!
#[implement(ITfEditSession)]
struct ReadSurroundingSession {
    context: ITfContext,
    out: Rc<RefCell<Option<String>>>,
}

impl ITfEditSession_Impl for ReadSurroundingSession_Impl {
    fn DoEditSession(&self, ec: u32) -> WinResult<()> {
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
                    if let Ok(r) = sel_range.Clone() {
                        if r.Collapse(ec, TF_ANCHOR_START).is_ok() {
                            let mut shifted = 0i32;
                            let _ = r.ShiftStart(ec, -128, &mut shifted, std::ptr::null());
                            let mut buf = [0u16; 128];
                            let mut got = 0u32;
                            if r.GetText(ec, 0, &mut buf, &mut got).is_ok() {
                                let text = String::from_utf16_lossy(&buf[..got as usize]);
                                *self.out.borrow_mut() = Some(text);
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }
}
