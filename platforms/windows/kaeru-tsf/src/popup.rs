//! Lightweight, non-activating native Win32 candidate popup window + live-conversion poll timer.
//!
//! Uses `WS_POPUP | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW` so it floats cleanly
//! below the text caret in any Windows 11 app without ever stealing keyboard focus!
use crate::pipe_client::LookupView;
use std::cell::RefCell;
use std::os::windows::ffi::OsStrExt;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use windows::core::{HRESULT, PCSTR, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint,
    FillRect, GetDC, GetDeviceCaps, GetMonitorInfoW, InvalidateRect, MonitorFromPoint, ReleaseDC,
    RoundRect, SelectObject, SetBkMode, SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
    DEFAULT_CHARSET, DEFAULT_PITCH, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER,
    FF_SWISS, FW_NORMAL, FW_SEMIBOLD, HFONT, HMONITOR, LOGPIXELSX, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_SOLID, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetMessageTime, GetWindowLongPtrW, KillTimer,
    RegisterClassExW, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, CS_DROPSHADOW,
    CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HWND_TOPMOST, MA_NOACTIVATE, SWP_NOACTIVATE,
    SWP_NOOWNERZORDER, SWP_SHOWWINDOW, SW_HIDE, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_MOUSEACTIVATE,
    WM_MOUSEWHEEL, WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

const POPUP_CLASS_NAME: &str = "KaeruImeCandidatePopupV2";
static NEXT_TIMER: AtomicUsize = AtomicUsize::new(1);
const ROW_HEIGHT: i32 = 30;
const CHIP_ROW_HEIGHT: i32 = 28;
const PAD_X: i32 = 10;
const PAD_Y: i32 = 6;
const FOOTER_HEIGHT: i32 = 22;

struct PopupState {
    lookup: LookupView,
    dpi: i32,
    timer: Option<(usize, Option<u64>)>,
    painted_at: Option<i32>,
    on_poll: Rc<dyn Fn(Option<u64>)>,
    on_click: Rc<dyn Fn(usize, Option<u64>)>,
    on_page: Rc<dyn Fn(isize)>,
}

pub struct CandidatePopup {
    hwnd: HWND,
    state: Rc<RefCell<PopupState>>,
}

impl Drop for CandidatePopup {
    fn drop(&mut self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                self.cancel_poll();
                let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *const RefCell<PopupState>;
                if !ptr.is_null() {
                    SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
                    drop(Rc::from_raw(ptr));
                }
                let _ = DestroyWindow(self.hwnd);
            }
            self.hwnd = HWND::default();
        }
    }
}

fn to_wide(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

#[inline]
fn scale_px(px_96: i32, dpi: i32) -> i32 {
    (px_96 * dpi + 48) / 96
}

fn resolve_dpi(mon: Option<HMONITOR>, hwnd: HWND) -> i32 {
    unsafe {
        if let Some(hmon) = mon {
            let shcore = to_wide("shcore.dll");
            if let Ok(hmod) = GetModuleHandleW(PCWSTR(shcore.as_ptr())) {
                if let Some(p) =
                    GetProcAddress(hmod, PCSTR(c"GetDpiForMonitor".as_ptr() as *const u8))
                {
                    type FnDpiMon =
                        unsafe extern "system" fn(HMONITOR, u32, *mut u32, *mut u32) -> HRESULT;
                    let f: FnDpiMon = std::mem::transmute(p);
                    let (mut dx, mut dy) = (0u32, 0u32);
                    if f(hmon, 0, &mut dx, &mut dy).is_ok() && (96..=384).contains(&dx) {
                        return dx as i32;
                    }
                }
            }
        }
        if !hwnd.0.is_null() {
            let user32 = to_wide("user32.dll");
            if let Ok(hmod) = GetModuleHandleW(PCWSTR(user32.as_ptr())) {
                if let Some(p) =
                    GetProcAddress(hmod, PCSTR(c"GetDpiForWindow".as_ptr() as *const u8))
                {
                    type FnDpiWin = unsafe extern "system" fn(HWND) -> u32;
                    let f: FnDpiWin = std::mem::transmute(p);
                    let d = f(hwnd);
                    if (96..=384).contains(&d) {
                        return d as i32;
                    }
                }
            }
        }
        let hdc = GetDC(HWND::default());
        if !hdc.0.is_null() {
            let d = GetDeviceCaps(hdc, LOGPIXELSX);
            let _ = ReleaseDC(HWND::default(), hdc);
            return d.clamp(96, 384);
        }
    }
    96
}

impl CandidatePopup {
    pub fn create(
        on_poll: Box<dyn Fn(Option<u64>)>,
        on_click: Box<dyn Fn(usize, Option<u64>)>,
        on_page: Box<dyn Fn(isize)>,
    ) -> Option<Self> {
        let hinst = crate::dll_hinstance();
        let cls_w = to_wide(POPUP_CLASS_NAME);
        unsafe {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW | CS_DROPSHADOW,
                lpfnWndProc: Some(popup_wnd_proc),
                hInstance: hinst,
                lpszClassName: PCWSTR(cls_w.as_ptr()),
                ..Default::default()
            };
            let _ = RegisterClassExW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW,
                PCWSTR(cls_w.as_ptr()),
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                220,
                100,
                HWND::default(),
                None,
                hinst,
                None,
            )
            .ok()?;

            let state = Rc::new(RefCell::new(PopupState {
                lookup: LookupView::default(),
                dpi: 96,
                timer: None,
                painted_at: None,
                on_poll: Rc::from(on_poll),
                on_click: Rc::from(on_click),
                on_page: Rc::from(on_page),
            }));
            let raw = Rc::into_raw(Rc::clone(&state));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);

            Some(Self { hwnd, state })
        }
    }

    pub fn cancel_poll(&self) {
        if let Ok(mut st) = self.state.try_borrow_mut() {
            if let Some((id, _)) = st.timer.take() {
                unsafe {
                    let _ = KillTimer(self.hwnd, id);
                }
            }
        }
    }

    pub fn set_poll_timer(&self, ms: Option<u32>, poll_id: Option<u64>) -> bool {
        self.cancel_poll();
        let Some(delay) = ms else { return true };
        let Ok(mut st) = self.state.try_borrow_mut() else {
            return false;
        };
        let id = NEXT_TIMER.fetch_add(1, Ordering::Relaxed);
        if unsafe { SetTimer(self.hwnd, id, delay.max(15), None) } == 0 {
            return false;
        }
        st.timer = Some((id, poll_id));
        true
    }

    pub fn has_completion(&self) -> bool {
        self.state.try_borrow().is_ok_and(|st| st.lookup.visible && st.lookup.compact_chip)
    }

    pub fn hide(&self) {
        if self.hwnd.0.is_null() {
            return;
        }
        if let Ok(mut st) = self.state.try_borrow_mut() {
            st.lookup.visible = false;
        }
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
        }
    }

    pub fn update(&self, lookup: &LookupView, anchor: Option<RECT>) {
        if self.hwnd.0.is_null() {
            return;
        }
        if !lookup.visible || lookup.candidates.is_empty() {
            self.hide();
            return;
        }
        if lookup.compact_chip {
            let cand = &lookup.candidates[0];
            let ann = lookup
                .annotations
                .first()
                .map(String::as_str)
                .unwrap_or("Tab");
            let max_chars = cand.chars().count();
            let (probe_x, probe_y) = if let Some(rc) = anchor {
                (rc.left, rc.bottom)
            } else {
                (120, 120)
            };
            unsafe {
                let mon =
                    MonitorFromPoint(POINT { x: probe_x, y: probe_y }, MONITOR_DEFAULTTONEAREST);
                let dpi = resolve_dpi(Some(mon), self.hwnd);
                if let Ok(mut st) = self.state.try_borrow_mut() {
                    st.painted_at = None;
                    st.lookup = lookup.clone();
                    st.dpi = dpi;
                }
                let chip_row_h = scale_px(CHIP_ROW_HEIGHT, dpi);
                let pad_y = scale_px(PAD_Y, dpi);
                let gap = scale_px(4, dpi);
                let ann_w = if ann.is_empty() { 0 } else { scale_px(46, dpi) };
                let width = ((max_chars as i32) * scale_px(16, dpi) + scale_px(36, dpi) + ann_w)
                    .clamp(scale_px(110, dpi), scale_px(440, dpi));
                let height = pad_y * 2 + chip_row_h;
                let (mut x, mut y) = if let Some(rc) = anchor {
                    (rc.left, rc.bottom + gap)
                } else {
                    (120, 120)
                };
                let mut mi = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if GetMonitorInfoW(mon, &mut mi).as_bool() {
                    let work = mi.rcWork;
                    if x + width > work.right {
                        x = (work.right - width).max(work.left);
                    }
                    if y + height > work.bottom {
                        if let Some(rc) = anchor {
                            y = (rc.top - height - gap).max(work.top);
                        } else {
                            y = (work.bottom - height).max(work.top);
                        }
                    }
                    x = x.max(work.left);
                    y = y.max(work.top);
                }
                let _ = SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    x,
                    y,
                    width,
                    height,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOOWNERZORDER,
                );
                let _ = InvalidateRect(self.hwnd, None, true);
            }
            return;
        }
        let page_size = (lookup.page_size as usize).clamp(1, 8);
        let cur = lookup.cursor_pos as usize;
        let page_start = (cur / page_size) * page_size;
        let visible_count = lookup
            .candidates
            .len()
            .saturating_sub(page_start)
            .min(page_size);
        let max_chars = lookup
            .candidates
            .iter()
            .skip(page_start)
            .take(visible_count)
            .map(|s| s.chars().count())
            .max()
            .unwrap_or(6);

        let (probe_x, probe_y) = if let Some(rc) = anchor {
            (rc.left, rc.bottom)
        } else {
            (120, 120)
        };

        // Resolve per-monitor DPI and clamp cleanly inside current monitor work area
        unsafe {
            let mon = MonitorFromPoint(POINT { x: probe_x, y: probe_y }, MONITOR_DEFAULTTONEAREST);
            let dpi = resolve_dpi(Some(mon), self.hwnd);
            if let Ok(mut st) = self.state.try_borrow_mut() {
                st.painted_at = None;
                st.lookup = lookup.clone();
                st.dpi = dpi;
            }

            let has_ann = lookup
                .annotations
                .iter()
                .skip(page_start)
                .take(visible_count)
                .any(|a| !a.is_empty());
            let ann_extra_w = if has_ann { scale_px(44, dpi) } else { 0 };
            let row_h = scale_px(ROW_HEIGHT, dpi);
            let pad_y = scale_px(PAD_Y, dpi);
            let footer_h = scale_px(FOOTER_HEIGHT, dpi);
            let gap = scale_px(4, dpi);
            let width = ((max_chars as i32) * scale_px(16, dpi) + scale_px(76, dpi) + ann_extra_w)
                .clamp(scale_px(190, dpi), scale_px(480, dpi));
            let height = pad_y * 2 + (visible_count as i32) * row_h + footer_h;

            let (mut x, mut y) = if let Some(rc) = anchor {
                (rc.left, rc.bottom + gap)
            } else {
                (120, 120)
            };

            let mut mi = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if GetMonitorInfoW(mon, &mut mi).as_bool() {
                let work = mi.rcWork;
                if x + width > work.right {
                    x = (work.right - width).max(work.left);
                }
                if y + height > work.bottom {
                    if let Some(rc) = anchor {
                        y = (rc.top - height - gap).max(work.top);
                    } else {
                        y = (work.bottom - height).max(work.top);
                    }
                }
                x = x.max(work.left);
                y = y.max(work.top);
            }
            let _ = SetWindowPos(
                self.hwnd,
                HWND_TOPMOST,
                x,
                y,
                width,
                height,
                SWP_NOACTIVATE | SWP_SHOWWINDOW | SWP_NOOWNERZORDER,
            );
            let _ = InvalidateRect(self.hwnd, None, true);
        }
    }
}

unsafe fn make_font(height: i32, bold: bool) -> HFONT {
    let face = to_wide("Yu Gothic UI");
    let mut name_buf = [0u16; 32];
    let n = face.len().min(32);
    name_buf[..n].copy_from_slice(&face[..n]);
    CreateFontW(
        height,
        0,
        0,
        0,
        if bold { FW_SEMIBOLD.0 as i32 } else { FW_NORMAL.0 as i32 },
        0,
        0,
        0,
        DEFAULT_CHARSET.0 as u32,
        OUT_DEFAULT_PRECIS.0 as u32,
        CLIP_DEFAULT_PRECIS.0 as u32,
        CLEARTYPE_QUALITY.0 as u32,
        (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
        PCWSTR(name_buf.as_ptr()),
    )
}

unsafe extern "system" fn popup_wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_TIMER => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<PopupState>;
            if !ptr.is_null() {
                let callback = (*ptr).try_borrow_mut().ok().and_then(|mut st| {
                    let poll_id = crate::client_state::take_poll(&mut st.timer, wparam.0)?;
                    Some((Rc::clone(&st.on_poll), poll_id))
                });
                if let Some((callback, poll_id)) = callback {
                    let _ = KillTimer(hwnd, wparam.0);
                    callback(poll_id);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<PopupState>;
            if !ptr.is_null() {
                let callback = (*ptr).try_borrow().ok().and_then(|st| {
                    let lookup = &st.lookup;
                    let row = if lookup.compact_chip {
                        0
                    } else {
                        let offset = y - scale_px(PAD_Y, st.dpi);
                        if offset < 0 {
                            return None;
                        }
                        (offset / scale_px(ROW_HEIGHT, st.dpi).max(1)) as usize
                    };
                    lookup
                        .accepts_click(row, st.painted_at, GetMessageTime())
                        .then(|| (Rc::clone(&st.on_click), row, lookup.candidate_id))
                });
                if let Some((callback, row, candidate_id)) = callback {
                    callback(row, candidate_id);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xffff) as i16;
            let page_delta: isize = if delta < 0 { 1 } else { -1 };
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<PopupState>;
            if !ptr.is_null() {
                let cb = (*ptr).try_borrow().ok().and_then(|st| {
                    st.lookup
                        .accepts_pointer(st.painted_at, GetMessageTime())
                        .then(|| Rc::clone(&st.on_page))
                });
                if let Some(f) = cb {
                    f(page_delta);
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rc);

            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<PopupState>;
            let dpi = if !ptr.is_null() {
                (*ptr)
                    .try_borrow()
                    .map(|st| st.dpi)
                    .unwrap_or_else(|_| resolve_dpi(None, hwnd))
            } else {
                resolve_dpi(None, hwnd)
            };
            let row_h = scale_px(ROW_HEIGHT, dpi);
            let pad_x = scale_px(PAD_X, dpi);
            let pad_y = scale_px(PAD_Y, dpi);
            let footer_h = scale_px(FOOTER_HEIGHT, dpi);
            let outer_rad = scale_px(10, dpi);
            let sel_rad = scale_px(6, dpi);
            let margin_x = scale_px(5, dpi);
            let row_gap = scale_px(2, dpi);
            let num_col_w = scale_px(20, dpi);
            let text_off_x = scale_px(22, dpi);
            let foot_off_x = scale_px(4, dpi);

            let dark = crate::langbar::is_apps_dark_theme();
            let (bg_c, border_c, sel_bg_c, sel_border_c, num_sel_c, num_c, text_sel_c, text_c, foot_c) =
                if dark {
                    (
                        rgb(32, 34, 36),
                        rgb(64, 70, 76),
                        rgb(34, 68, 52),
                        rgb(74, 184, 126),
                        rgb(112, 224, 162),
                        rgb(142, 152, 160),
                        rgb(242, 248, 244),
                        rgb(228, 232, 236),
                        rgb(148, 156, 164),
                    )
                } else {
                    (
                        rgb(252, 253, 252),
                        rgb(210, 220, 214),
                        rgb(225, 245, 234),
                        rgb(76, 175, 120),
                        rgb(22, 128, 72),
                        rgb(130, 142, 136),
                        rgb(15, 42, 28),
                        rgb(30, 36, 33),
                        rgb(120, 132, 126),
                    )
                };

            let bg_brush = CreateSolidBrush(bg_c);
            let border_pen = CreatePen(PS_SOLID, 1, border_c);
            let sel_brush = CreateSolidBrush(sel_bg_c);
            let sel_pen = CreatePen(PS_SOLID, 1, sel_border_c);

            FillRect(hdc, &rc, bg_brush);
            let old_pen = SelectObject(hdc, border_pen);
            let old_brush = SelectObject(hdc, bg_brush);
            let _ = RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, outer_rad, outer_rad);
            SetBkMode(hdc, TRANSPARENT);

            let main_font = make_font(-scale_px(16, dpi), false);
            let bold_font = make_font(-scale_px(16, dpi), true);
            let small_font = make_font(-scale_px(12, dpi), false);
            let old_font = SelectObject(hdc, main_font);

            if !ptr.is_null() {
                if let Ok(mut st) = (*ptr).try_borrow_mut() {
                    st.painted_at.get_or_insert_with(|| GetTickCount() as i32);
                    let lk = &st.lookup;
                    if lk.compact_chip && !lk.candidates.is_empty() {
                        let cand = &lk.candidates[0];
                        let ann = lk
                            .annotations
                            .first()
                            .map(String::as_str)
                            .filter(|s| !s.is_empty());
                        let mut chip_rc = RECT {
                            left: rc.left + pad_x,
                            top: rc.top + pad_y,
                            right: rc.right - pad_x,
                            bottom: rc.bottom - pad_y,
                        };
                        if let Some(badge) = ann {
                            let badge_w = scale_px(36, dpi);
                            let badge_rc = RECT {
                                left: (chip_rc.right - badge_w).max(chip_rc.left),
                                top: chip_rc.top + scale_px(2, dpi),
                                right: chip_rc.right,
                                bottom: chip_rc.bottom - scale_px(2, dpi),
                            };
                            SelectObject(hdc, sel_pen);
                            SelectObject(hdc, sel_brush);
                            let _ = RoundRect(
                                hdc,
                                badge_rc.left,
                                badge_rc.top,
                                badge_rc.right,
                                badge_rc.bottom,
                                sel_rad,
                                sel_rad,
                            );
                            SelectObject(hdc, small_font);
                            SetTextColor(hdc, num_sel_c);
                            let mut badge_w_txt = to_wide(badge);
                            let badge_len = badge_w_txt.len().saturating_sub(1);
                            let mut brc = badge_rc;
                            if badge_len > 0 {
                                let _ = DrawTextW(
                                    hdc,
                                    &mut badge_w_txt[..badge_len],
                                    &mut brc,
                                    windows::Win32::Graphics::Gdi::DT_CENTER
                                        | DT_VCENTER
                                        | DT_SINGLELINE
                                        | DT_NOPREFIX,
                                );
                            }
                            chip_rc.right = (badge_rc.left - scale_px(8, dpi)).max(chip_rc.left);
                        }
                        SelectObject(hdc, main_font);
                        SetTextColor(hdc, text_c);
                        let mut text_w = to_wide(cand);
                        let text_len = text_w.len().saturating_sub(1);
                        if text_len > 0 {
                            let _ = DrawTextW(
                                hdc,
                                &mut text_w[..text_len],
                                &mut chip_rc,
                                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                            );
                        }
                    } else {
                    let page_size = (lk.page_size as usize).clamp(1, 8);
                    let cur = lk.cursor_pos as usize;
                    let page_idx = cur / page_size;
                    let page_start = page_idx * page_size;
                    let total_pages = lk.candidates.len().div_ceil(page_size).max(1);

                    for (row, cand) in lk
                        .candidates
                        .iter()
                        .skip(page_start)
                        .take(page_size)
                        .enumerate()
                    {
                        let global_idx = page_start + row;
                        let is_sel = lk.cursor_visible && global_idx == cur;
                        let top = pad_y + (row as i32) * row_h;
                        let mut row_rc = RECT {
                            left: rc.left + margin_x,
                            top,
                            right: rc.right - margin_x,
                            bottom: top + row_h - row_gap,
                        };
                        if is_sel {
                            SelectObject(hdc, sel_pen);
                            SelectObject(hdc, sel_brush);
                            let _ = RoundRect(
                                hdc,
                                row_rc.left,
                                row_rc.top,
                                row_rc.right,
                                row_rc.bottom,
                                sel_rad,
                                sel_rad,
                            );
                        }
                        let mut num_rc = RECT {
                            left: row_rc.left + pad_x,
                            top: row_rc.top,
                            right: row_rc.left + pad_x + num_col_w,
                            bottom: row_rc.bottom,
                        };
                        SelectObject(hdc, small_font);
                        SetTextColor(hdc, if is_sel { num_sel_c } else { num_c });
                        let mut num_w = to_wide(&format!("{}", row + 1));
                        let num_len = num_w.len().saturating_sub(1);
                        let _ = DrawTextW(
                            hdc,
                            &mut num_w[..num_len],
                            &mut num_rc,
                            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );

                        row_rc.left += pad_x + text_off_x;
                        row_rc.right -= pad_x;
                        let ann_opt = lk
                            .annotations
                            .get(global_idx)
                            .map(String::as_str)
                            .filter(|s| !s.is_empty());
                        if let Some(ann) = ann_opt {
                            let ann_col_w = scale_px(42, dpi);
                            let mut ann_rc = RECT {
                                left: (row_rc.right - ann_col_w).max(row_rc.left),
                                top: row_rc.top,
                                right: row_rc.right,
                                bottom: row_rc.bottom,
                            };
                            SelectObject(hdc, small_font);
                            SetTextColor(hdc, if is_sel { num_sel_c } else { foot_c });
                            let mut ann_w = to_wide(ann);
                            let ann_len = ann_w.len().saturating_sub(1);
                            if ann_len > 0 {
                                let _ = DrawTextW(
                                    hdc,
                                    &mut ann_w[..ann_len],
                                    &mut ann_rc,
                                    DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                                );
                            }
                            row_rc.right -= ann_col_w + scale_px(4, dpi);
                        }
                        SelectObject(hdc, if is_sel { bold_font } else { main_font });
                        SetTextColor(hdc, if is_sel { text_sel_c } else { text_c });
                        let mut text_w = to_wide(cand);
                        let text_len = text_w.len().saturating_sub(1);
                        if text_len > 0 {
                            let _ = DrawTextW(
                                hdc,
                                &mut text_w[..text_len],
                                &mut row_rc,
                                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                            );
                        }
                    }

                    // Footer: page count + brand
                    let mut foot_rc = RECT {
                        left: rc.left + pad_x + foot_off_x,
                        top: rc.bottom - footer_h,
                        right: rc.right - pad_x,
                        bottom: rc.bottom - row_gap,
                    };
                    SelectObject(hdc, small_font);
                    SetTextColor(hdc, foot_c);
                    let mut foot_w = to_wide(&format!(
                        "{}/{} ({}件)  Kaeru IME",
                        page_idx + 1,
                        total_pages,
                        lk.candidates.len()
                    ));
                    let foot_len = foot_w.len().saturating_sub(1);
                    let _ = DrawTextW(
                        hdc,
                        &mut foot_w[..foot_len],
                        &mut foot_rc,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                    );
                    }
                }
            }

            SelectObject(hdc, old_font);
            SelectObject(hdc, old_pen);
            SelectObject(hdc, old_brush);
            let _ = DeleteObject(bg_brush);
            let _ = DeleteObject(border_pen);
            let _ = DeleteObject(sel_brush);
            let _ = DeleteObject(sel_pen);
            let _ = DeleteObject(main_font);
            let _ = DeleteObject(bold_font);
            let _ = DeleteObject(small_font);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
