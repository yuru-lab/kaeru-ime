//! Lightweight, non-activating native Win32 candidate popup window + live-conversion poll timer.
//!
//! Uses `WS_POPUP | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW` with native Windows 11
//! DWM rounded corners (`DWMWCP_ROUND`) and a clean macOS-inspired Light/Dark neutral visual
//! grammar so it floats cleanly below the caret without ever stealing keyboard focus.
use crate::client_state::{
    accent_uses_dark_text, parse_dwm_accent_colorref, popup_draw_row_divider, popup_has_footer,
    popup_has_tabs, popup_hit_tab, popup_tab_segment_bounds,
};
use crate::pipe_client::LookupView;
use std::cell::RefCell;
use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use windows::core::{HRESULT, PCSTR, PCWSTR};
use windows::Win32::Foundation::{
    FreeLibrary, COLORREF, HMODULE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint,
    FillRect, GetDC, GetDeviceCaps, GetMonitorInfoW, GetTextExtentPoint32W, InvalidateRect, LineTo,
    MonitorFromPoint, MoveToEx, ReleaseDC, RoundRect, SelectObject, SetBkMode, SetTextColor,
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DT_CENTER,
    DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, FF_SWISS,
    FW_NORMAL, FW_SEMIBOLD, HFONT, HMONITOR, LOGPIXELSX, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_NULL, PS_SOLID, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetMessageTime, GetWindowLongPtrW, KillTimer,
    RegisterClassExW, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, CS_DROPSHADOW,
    CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HWND_TOPMOST, MA_NOACTIVATE, SWP_NOACTIVATE,
    SWP_NOOWNERZORDER, SWP_SHOWWINDOW, SW_HIDE, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_MOUSEACTIVATE,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

const POPUP_CLASS_NAME: &str = "KaeruImeCandidatePopupV2";
const WM_MOUSELEAVE: u32 = 0x02A3;
const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
const DWMWCP_ROUND: u32 = 2;

static NEXT_TIMER: AtomicUsize = AtomicUsize::new(1);
const ROW_HEIGHT: i32 = 30;
const CHIP_ROW_HEIGHT: i32 = 28;
const PAD_X: i32 = 8;
const PAD_Y: i32 = 6;
const FOOTER_HEIGHT: i32 = 20;
const TAB_BAR_HEIGHT: i32 = 30;

struct PopupState {
    lookup: LookupView,
    dpi: i32,
    dwm_rounded: bool,
    last_dark: Option<bool>,
    hovered_row: Option<usize>,
    hovered_tab: Option<usize>,
    tracking_mouse: bool,
    timer: Option<(usize, Option<u64>)>,
    painted_at: Option<i32>,
    on_poll: Rc<dyn Fn(Option<u64>)>,
    on_click: Rc<dyn Fn(usize, Option<u64>)>,
    on_page: Rc<dyn Fn(isize)>,
    on_tab_select: Rc<dyn Fn(usize, Option<u64>)>,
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

unsafe fn set_dwm_u32_attr(hwnd: HWND, attr: u32, val: u32) -> bool {
    let dll_w = to_wide("dwmapi.dll");
    let (hmod, loaded_by_us): (HMODULE, bool) =
        if let Ok(existing) = GetModuleHandleW(PCWSTR(dll_w.as_ptr())) {
            (existing, false)
        } else if let Ok(loaded) = LoadLibraryW(PCWSTR(dll_w.as_ptr())) {
            (loaded, true)
        } else {
            return false;
        };
    let ok = if let Some(p) =
        GetProcAddress(hmod, PCSTR(c"DwmSetWindowAttribute".as_ptr() as *const u8))
    {
        type FnDwmSetAttr =
            unsafe extern "system" fn(HWND, u32, *const c_void, u32) -> HRESULT;
        let f: FnDwmSetAttr = std::mem::transmute(p);
        f(
            hwnd,
            attr,
            (&val as *const u32).cast::<c_void>(),
            std::mem::size_of::<u32>() as u32,
        )
        .is_ok()
    } else {
        false
    };
    if loaded_by_us {
        let _ = FreeLibrary(hmod);
    }
    ok
}

fn read_windows_accent_rgb(dark: bool) -> (u8, u8, u8) {
    let fallback = if dark { (10, 132, 255) } else { (0, 122, 255) };
    let subkey = to_wide("Software\\Microsoft\\Windows\\DWM");
    let value_name = to_wide("AccentColor");
    let mut data: u32 = 0;
    let mut data_len = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value_name.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut data as *mut u32).cast::<c_void>()),
            Some(&mut data_len),
        )
    };
    if status.is_ok() {
        if let Some(c) = parse_dwm_accent_colorref(data) {
            return c;
        }
    }
    fallback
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
        if bold {
            FW_SEMIBOLD.0 as i32
        } else {
            FW_NORMAL.0 as i32
        },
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

unsafe fn measure_max_text_width<'a>(
    hwnd: HWND,
    dpi: i32,
    texts: impl IntoIterator<Item = &'a str>,
) -> i32 {
    let hdc = GetDC(hwnd);
    if hdc.0.is_null() {
        return scale_px(96, dpi);
    }
    let font = make_font(-scale_px(16, dpi), true);
    let old = SelectObject(hdc, font);
    let mut max_w = 0i32;
    for s in texts {
        let wide = to_wide(s);
        let len = wide.len().saturating_sub(1);
        if len > 0 {
            let mut sz = SIZE::default();
            if GetTextExtentPoint32W(hdc, &wide[..len], &mut sz).as_bool() {
                max_w = max_w.max(sz.cx);
            }
        }
    }
    SelectObject(hdc, old);
    let _ = DeleteObject(font);
    let _ = ReleaseDC(hwnd, hdc);
    max_w
}

impl CandidatePopup {
    pub fn create(
        on_poll: Box<dyn Fn(Option<u64>)>,
        on_click: Box<dyn Fn(usize, Option<u64>)>,
        on_page: Box<dyn Fn(isize)>,
        on_tab_select: Box<dyn Fn(usize, Option<u64>)>,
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
                200,
                100,
                HWND::default(),
                None,
                hinst,
                None,
            )
            .ok()?;

            let dwm_rounded =
                set_dwm_u32_attr(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND);
            let dark = crate::langbar::is_apps_dark_theme();
            let _ = set_dwm_u32_attr(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, u32::from(dark));

            let state = Rc::new(RefCell::new(PopupState {
                lookup: LookupView::default(),
                dpi: 96,
                dwm_rounded,
                last_dark: Some(dark),
                hovered_row: None,
                hovered_tab: None,
                tracking_mouse: false,
                timer: None,
                painted_at: None,
                on_poll: Rc::from(on_poll),
                on_click: Rc::from(on_click),
                on_page: Rc::from(on_page),
                on_tab_select: Rc::from(on_tab_select),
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
        self.state
            .try_borrow()
            .is_ok_and(|st| st.lookup.visible && st.lookup.compact_chip)
    }

    pub fn hide(&self) {
        if self.hwnd.0.is_null() {
            return;
        }
        if let Ok(mut st) = self.state.try_borrow_mut() {
            st.lookup.visible = false;
            st.hovered_row = None;
            st.hovered_tab = None;
            st.tracking_mouse = false;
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
        let dark = crate::langbar::is_apps_dark_theme();
        let (probe_x, probe_y) = if let Some(rc) = anchor {
            (rc.left, rc.bottom)
        } else {
            (120, 120)
        };
        unsafe {
            let mon = MonitorFromPoint(POINT { x: probe_x, y: probe_y }, MONITOR_DEFAULTTONEAREST);
            let dpi = resolve_dpi(Some(mon), self.hwnd);
            let mut refresh_dark = false;
            if let Ok(mut st) = self.state.try_borrow_mut() {
                st.painted_at = None;
                st.hovered_row = None;
                st.hovered_tab = None;
                st.tracking_mouse = false;
                st.lookup = lookup.clone();
                st.dpi = dpi;
                if st.last_dark != Some(dark) {
                    st.last_dark = Some(dark);
                    refresh_dark = true;
                }
            }
            if refresh_dark {
                let _ = set_dwm_u32_attr(self.hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, u32::from(dark));
            }

            let pad_y = scale_px(PAD_Y, dpi);
            let gap = scale_px(4, dpi);
            let (width, height) = if lookup.compact_chip {
                let cand = &lookup.candidates[0];
                let ann = lookup
                    .annotations
                    .first()
                    .map(String::as_str)
                    .unwrap_or("Tab");
                let text_w = measure_max_text_width(self.hwnd, dpi, [cand.as_str()]);
                let ann_w = if ann.is_empty() {
                    0
                } else {
                    scale_px(42, dpi)
                };
                let w = (text_w + scale_px(32, dpi) + ann_w)
                    .clamp(scale_px(110, dpi), scale_px(440, dpi));
                let h = pad_y * 2 + scale_px(CHIP_ROW_HEIGHT, dpi);
                (w, h)
            } else {
                let page_size = (lookup.page_size as usize).clamp(1, 8);
                let cur = lookup.cursor_pos as usize;
                let page_start = (cur / page_size) * page_size;
                let visible_count = lookup
                    .candidates
                    .len()
                    .saturating_sub(page_start)
                    .min(page_size);
                let text_w = measure_max_text_width(
                    self.hwnd,
                    dpi,
                    lookup
                        .candidates
                        .iter()
                        .skip(page_start)
                        .take(visible_count)
                        .map(String::as_str),
                );
                let has_ann = lookup
                    .annotations
                    .iter()
                    .skip(page_start)
                    .take(visible_count)
                    .any(|a| !a.is_empty());
                let ann_extra_w = if has_ann { scale_px(44, dpi) } else { 0 };
                let row_h = scale_px(ROW_HEIGHT, dpi);
                let has_tabs = popup_has_tabs(lookup);
                let has_footer = popup_has_footer(lookup.candidates.len(), page_size);
                let bottom_h = if has_tabs {
                    scale_px(TAB_BAR_HEIGHT, dpi) + scale_px(4, dpi)
                } else if has_footer {
                    scale_px(FOOTER_HEIGHT, dpi) + scale_px(4, dpi)
                } else {
                    0
                };
                let tab_min_w = if has_tabs {
                    let per_tab = scale_px(56, dpi);
                    let foot_w = if has_footer { scale_px(44, dpi) } else { 0 };
                    (lookup.tabs.len() as i32) * per_tab + foot_w + scale_px(24, dpi)
                } else {
                    0
                };
                let max_w = scale_px(440, dpi);
                let min_w = scale_px(156, dpi).max(tab_min_w).min(max_w);
                let w = (text_w + scale_px(56, dpi) + ann_extra_w).clamp(min_w, max_w);
                let h = pad_y * 2 + (visible_count as i32) * row_h + bottom_h;
                (w, h)
            };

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

fn tab_bar_layout(
    lookup: &LookupView,
    client_w: i32,
    dpi: i32,
) -> Option<(RECT, Vec<(i32, i32)>)> {
    if !lookup.visible || lookup.candidates.is_empty() || !popup_has_tabs(lookup) {
        return None;
    }
    let page_size = (lookup.page_size as usize).clamp(1, 8);
    let cur = lookup.cursor_pos as usize;
    let page_start = (cur / page_size) * page_size;
    let visible_count = lookup
        .candidates
        .len()
        .saturating_sub(page_start)
        .min(page_size);
    let pad_y = scale_px(PAD_Y, dpi);
    let row_h = scale_px(ROW_HEIGHT, dpi);
    let sep_y = pad_y + (visible_count as i32) * row_h + scale_px(2, dpi);
    let bar_top = sep_y + scale_px(4, dpi);
    let bar_h = scale_px(24, dpi);
    let has_footer = popup_has_footer(lookup.candidates.len(), page_size);
    let margin = scale_px(10, dpi);
    let foot_reserve = if has_footer { scale_px(44, dpi) } else { 0 };
    let avail_l = margin;
    let avail_r = (client_w - margin - foot_reserve).max(avail_l + scale_px(60, dpi));
    let ideal_w = ((lookup.tabs.len() as i32) * scale_px(54, dpi)).min(avail_r - avail_l);
    let strip_l = if has_footer {
        avail_l
    } else {
        avail_l + ((avail_r - avail_l) - ideal_w) / 2
    };
    let strip_r = strip_l + ideal_w;
    let segs = popup_tab_segment_bounds(strip_l, strip_r, lookup.tabs.len());
    Some((
        RECT {
            left: strip_l,
            top: bar_top,
            right: strip_r,
            bottom: bar_top + bar_h,
        },
        segs,
    ))
}

fn hovered_tab_at_point(
    lookup: &LookupView,
    x: i32,
    y: i32,
    client_w: i32,
    dpi: i32,
) -> Option<usize> {
    let (bar_rc, segs) = tab_bar_layout(lookup, client_w, dpi)?;
    popup_hit_tab(x, y, bar_rc.top, bar_rc.bottom, &segs)
}

fn hovered_row_at_y(lookup: &LookupView, y: i32, dpi: i32) -> Option<usize> {
    if !lookup.visible || lookup.candidates.is_empty() {
        return None;
    }
    let pad_y = scale_px(PAD_Y, dpi);
    let offset = y - pad_y;
    if offset < 0 {
        return None;
    }
    if lookup.compact_chip {
        let chip_h = scale_px(CHIP_ROW_HEIGHT, dpi);
        return (offset < chip_h).then_some(0);
    }
    let page_size = (lookup.page_size as usize).clamp(1, 8);
    let cur = lookup.cursor_pos as usize;
    let page_start = (cur / page_size) * page_size;
    let visible_count = lookup
        .candidates
        .len()
        .saturating_sub(page_start)
        .min(page_size);
    let row = (offset / scale_px(ROW_HEIGHT, dpi).max(1)) as usize;
    (row < visible_count).then_some(row)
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
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xffff) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
            let mut rc = RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rc);
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<PopupState>;
            if !ptr.is_null() {
                let mut repaint = false;
                if let Ok(mut st) = (*ptr).try_borrow_mut() {
                    if !st.tracking_mouse {
                        let mut tme = TRACKMOUSEEVENT {
                            cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                            dwFlags: TME_LEAVE,
                            hwndTrack: hwnd,
                            dwHoverTime: 0,
                        };
                        if TrackMouseEvent(&mut tme).is_ok() {
                            st.tracking_mouse = true;
                        }
                    }
                    let next_row = hovered_row_at_y(&st.lookup, y, st.dpi);
                    let next_tab = if next_row.is_none() {
                        hovered_tab_at_point(&st.lookup, x, y, rc.right - rc.left, st.dpi)
                    } else {
                        None
                    };
                    if st.hovered_row != next_row || st.hovered_tab != next_tab {
                        st.hovered_row = next_row;
                        st.hovered_tab = next_tab;
                        repaint = true;
                    }
                }
                if repaint {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<PopupState>;
            if !ptr.is_null() {
                let mut repaint = false;
                if let Ok(mut st) = (*ptr).try_borrow_mut() {
                    st.tracking_mouse = false;
                    if st.hovered_row.take().is_some() || st.hovered_tab.take().is_some() {
                        repaint = true;
                    }
                }
                if repaint {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xffff) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
            let mut rc = RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rc);
            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<PopupState>;
            if !ptr.is_null() {
                enum ClickTarget {
                    Row(Rc<dyn Fn(usize, Option<u64>)>, usize, Option<u64>),
                    Tab(Rc<dyn Fn(usize, Option<u64>)>, usize, Option<u64>),
                }
                let target = (*ptr).try_borrow().ok().and_then(|st| {
                    let lookup = &st.lookup;
                    let msg_time = GetMessageTime();
                    if let Some(row) = hovered_row_at_y(lookup, y, st.dpi) {
                        return lookup
                            .accepts_click(row, st.painted_at, msg_time)
                            .then(|| {
                                ClickTarget::Row(Rc::clone(&st.on_click), row, lookup.candidate_id)
                            });
                    }
                    if let Some(tab) =
                        hovered_tab_at_point(lookup, x, y, rc.right - rc.left, st.dpi)
                    {
                        return lookup
                            .accepts_pointer(st.painted_at, msg_time)
                            .then(|| {
                                ClickTarget::Tab(
                                    Rc::clone(&st.on_tab_select),
                                    tab,
                                    lookup.candidate_id,
                                )
                            });
                    }
                    None
                });
                match target {
                    Some(ClickTarget::Row(cb, row, cid)) => cb(row, cid),
                    Some(ClickTarget::Tab(cb, tab, cid)) => cb(tab, cid),
                    None => {}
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
            let (dpi, dwm_rounded) = if !ptr.is_null() {
                (*ptr)
                    .try_borrow()
                    .map(|st| (st.dpi, st.dwm_rounded))
                    .unwrap_or_else(|_| (resolve_dpi(None, hwnd), false))
            } else {
                (resolve_dpi(None, hwnd), false)
            };
            let row_h = scale_px(ROW_HEIGHT, dpi);
            let pad_x = scale_px(PAD_X, dpi);
            let pad_y = scale_px(PAD_Y, dpi);
            let footer_h = scale_px(FOOTER_HEIGHT, dpi);
            let sel_rad = scale_px(14, dpi); // RoundRect takes diameter (7px radius)
            let margin_x = scale_px(6, dpi);
            let num_col_w = scale_px(18, dpi);
            let text_off_x = scale_px(26, dpi);

            let dark = crate::langbar::is_apps_dark_theme();
            let (acc_r, acc_g, acc_b) = read_windows_accent_rgb(dark);
            let sel_bg_c = rgb(acc_r, acc_g, acc_b);
            let dark_on_accent = accent_uses_dark_text(acc_r, acc_g, acc_b);
            let (text_sel_c, num_sel_c) = if dark_on_accent {
                (rgb(24, 26, 30), rgb(64, 68, 76))
            } else {
                (rgb(255, 255, 255), rgb(224, 236, 255))
            };
            let (
                bg_c,
                border_c,
                div_c,
                hover_c,
                badge_bg_c,
                tab_active_c,
                num_c,
                text_c,
                foot_c,
            ) = if dark {
                (
                    rgb(36, 37, 40),
                    rgb(68, 70, 76),
                    rgb(52, 54, 58),
                    rgb(52, 54, 60),
                    rgb(50, 52, 57),
                    rgb(68, 71, 78),
                    rgb(146, 150, 158),
                    rgb(242, 243, 245),
                    rgb(154, 158, 166),
                )
            } else {
                (
                    rgb(249, 249, 251),
                    rgb(220, 222, 228),
                    rgb(235, 236, 240),
                    rgb(238, 240, 244),
                    rgb(234, 236, 241),
                    rgb(218, 221, 228),
                    rgb(142, 146, 154),
                    rgb(28, 30, 34),
                    rgb(124, 128, 136),
                )
            };

            let bg_brush = CreateSolidBrush(bg_c);
            let border_pen = CreatePen(PS_SOLID, 1, border_c);
            let div_pen = CreatePen(PS_SOLID, 1, div_c);
            let null_pen = CreatePen(PS_NULL, 0, COLORREF(0));
            let sel_brush = CreateSolidBrush(sel_bg_c);
            let hover_brush = CreateSolidBrush(hover_c);
            let badge_brush = CreateSolidBrush(badge_bg_c);
            let tab_active_brush = CreateSolidBrush(tab_active_c);

            FillRect(hdc, &rc, bg_brush);
            let old_pen = SelectObject(hdc, null_pen);
            let old_brush = SelectObject(hdc, bg_brush);
            if !dwm_rounded {
                SelectObject(hdc, border_pen);
                let _ = RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, 0, 0);
            }
            SetBkMode(hdc, TRANSPARENT);

            let main_font = make_font(-scale_px(16, dpi), false);
            let bold_font = make_font(-scale_px(16, dpi), true);
            let small_font = make_font(-scale_px(12, dpi), false);
            let small_bold_font = make_font(-scale_px(12, dpi), true);
            let old_font = SelectObject(hdc, main_font);

            if !ptr.is_null() {
                if let Ok(mut st) = (*ptr).try_borrow_mut() {
                    st.painted_at.get_or_insert_with(|| GetTickCount() as i32);
                    let hovered_row = st.hovered_row;
                    let hovered_tab = st.hovered_tab;
                    let lk = &st.lookup;
                    if lk.compact_chip && !lk.candidates.is_empty() {
                        let cand = &lk.candidates[0];
                        let ann = lk
                            .annotations
                            .first()
                            .map(String::as_str)
                            .filter(|s| !s.is_empty());
                        let pill_rc = RECT {
                            left: rc.left + margin_x,
                            top: rc.top + pad_y,
                            right: rc.right - margin_x,
                            bottom: rc.bottom - pad_y,
                        };
                        if hovered_row == Some(0) {
                            SelectObject(hdc, null_pen);
                            SelectObject(hdc, hover_brush);
                            let _ = RoundRect(
                                hdc,
                                pill_rc.left,
                                pill_rc.top,
                                pill_rc.right,
                                pill_rc.bottom,
                                sel_rad,
                                sel_rad,
                            );
                        }
                        let mut chip_rc = RECT {
                            left: pill_rc.left + pad_x,
                            top: pill_rc.top,
                            right: pill_rc.right - pad_x,
                            bottom: pill_rc.bottom,
                        };
                        if let Some(badge) = ann {
                            let badge_w = scale_px(34, dpi);
                            let badge_rc = RECT {
                                left: (chip_rc.right - badge_w).max(chip_rc.left),
                                top: chip_rc.top + scale_px(3, dpi),
                                right: chip_rc.right,
                                bottom: chip_rc.bottom - scale_px(3, dpi),
                            };
                            SelectObject(hdc, null_pen);
                            SelectObject(hdc, badge_brush);
                            let _ = RoundRect(
                                hdc,
                                badge_rc.left,
                                badge_rc.top,
                                badge_rc.right,
                                badge_rc.bottom,
                                scale_px(10, dpi),
                                scale_px(10, dpi),
                            );
                            SelectObject(hdc, small_font);
                            SetTextColor(hdc, foot_c);
                            let mut badge_w_txt = to_wide(badge);
                            let badge_len = badge_w_txt.len().saturating_sub(1);
                            let mut brc = badge_rc;
                            if badge_len > 0 {
                                let _ = DrawTextW(
                                    hdc,
                                    &mut badge_w_txt[..badge_len],
                                    &mut brc,
                                    DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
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
                                DT_LEFT
                                    | DT_VCENTER
                                    | DT_SINGLELINE
                                    | DT_NOPREFIX
                                    | DT_END_ELLIPSIS,
                            );
                        }
                    } else {
                        let page_size = (lk.page_size as usize).clamp(1, 8);
                        let cur = lk.cursor_pos as usize;
                        let page_idx = cur / page_size;
                        let page_start = page_idx * page_size;
                        let total_pages = lk.candidates.len().div_ceil(page_size).max(1);
                        let visible_count = lk
                            .candidates
                            .len()
                            .saturating_sub(page_start)
                            .min(page_size);
                        let selected_row = if lk.cursor_visible
                            && cur >= page_start
                            && cur < page_start + visible_count
                        {
                            Some(cur - page_start)
                        } else {
                            None
                        };

                        for (row, cand) in lk
                            .candidates
                            .iter()
                            .skip(page_start)
                            .take(visible_count)
                            .enumerate()
                        {
                            let global_idx = page_start + row;
                            let is_sel = selected_row == Some(row);
                            let is_hov = !is_sel && hovered_row == Some(row);
                            let top = pad_y + (row as i32) * row_h;
                            let mut row_rc = RECT {
                                left: rc.left + margin_x,
                                top,
                                right: rc.right - margin_x,
                                bottom: top + row_h,
                            };
                            if is_sel || is_hov {
                                SelectObject(hdc, null_pen);
                                SelectObject(hdc, if is_sel { sel_brush } else { hover_brush });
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

                            if popup_draw_row_divider(row, visible_count, selected_row, hovered_row)
                            {
                                let sep_inset = margin_x + pad_x;
                                let sep_y = row_rc.bottom - 1;
                                SelectObject(hdc, div_pen);
                                let _ = MoveToEx(hdc, rc.left + sep_inset, sep_y, None);
                                let _ = LineTo(hdc, rc.right - sep_inset, sep_y);
                            }

                            // Right-aligned 1-based shortcut digit inside subtle gutter
                            let mut num_rc = RECT {
                                left: row_rc.left + scale_px(4, dpi),
                                top: row_rc.top,
                                right: row_rc.left + scale_px(4, dpi) + num_col_w,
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
                                DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                            );

                            row_rc.left += text_off_x + scale_px(4, dpi);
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
                                    DT_LEFT
                                        | DT_VCENTER
                                        | DT_SINGLELINE
                                        | DT_NOPREFIX
                                        | DT_END_ELLIPSIS,
                                );
                            }
                        }

                        // Bottom category tab bar (macOS Sequoia segmented pill) and/or multi-page counter
                        let has_tabs = popup_has_tabs(lk);
                        let has_footer = popup_has_footer(lk.candidates.len(), page_size);
                        if has_tabs || has_footer {
                            let sep_y = pad_y + (visible_count as i32) * row_h + scale_px(2, dpi);
                            let sep_inset = margin_x + pad_x;
                            SelectObject(hdc, div_pen);
                            let _ = MoveToEx(hdc, rc.left + sep_inset, sep_y, None);
                            let _ = LineTo(hdc, rc.right - sep_inset, sep_y);

                            if let Some((bar_rc, segs)) =
                                tab_bar_layout(lk, rc.right - rc.left, dpi)
                            {
                                let active_tab = lk.active_tab.min(lk.tabs.len().saturating_sub(1));
                                SelectObject(hdc, null_pen);
                                SelectObject(hdc, badge_brush);
                                let _ = RoundRect(
                                    hdc,
                                    bar_rc.left,
                                    bar_rc.top,
                                    bar_rc.right,
                                    bar_rc.bottom,
                                    scale_px(12, dpi),
                                    scale_px(12, dpi),
                                );
                                for (idx, &(seg_l, seg_r)) in segs.iter().enumerate() {
                                    let is_active = idx == active_tab;
                                    let is_hov = !is_active && hovered_tab == Some(idx);
                                    if is_active || is_hov {
                                        SelectObject(hdc, null_pen);
                                        SelectObject(
                                            hdc,
                                            if is_active {
                                                tab_active_brush
                                            } else {
                                                hover_brush
                                            },
                                        );
                                        let inset = scale_px(1, dpi);
                                        let _ = RoundRect(
                                            hdc,
                                            seg_l + inset,
                                            bar_rc.top + inset,
                                            seg_r - inset,
                                            bar_rc.bottom - inset,
                                            scale_px(10, dpi),
                                            scale_px(10, dpi),
                                        );
                                    }
                                    if idx + 1 < segs.len()
                                        && idx != active_tab
                                        && idx + 1 != active_tab
                                    {
                                        SelectObject(hdc, div_pen);
                                        let pad_div = scale_px(5, dpi);
                                        let _ =
                                            MoveToEx(hdc, seg_r, bar_rc.top + pad_div, None);
                                        let _ = LineTo(hdc, seg_r, bar_rc.bottom - pad_div);
                                    }
                                    let mut tab_rc = RECT {
                                        left: seg_l,
                                        top: bar_rc.top,
                                        right: seg_r,
                                        bottom: bar_rc.bottom,
                                    };
                                    SelectObject(
                                        hdc,
                                        if is_active {
                                            small_bold_font
                                        } else {
                                            small_font
                                        },
                                    );
                                    SetTextColor(hdc, if is_active { text_c } else { foot_c });
                                    let mut lbl_w = to_wide(&lk.tabs[idx]);
                                    let lbl_len = lbl_w.len().saturating_sub(1);
                                    if lbl_len > 0 {
                                        let _ = DrawTextW(
                                            hdc,
                                            &mut lbl_w[..lbl_len],
                                            &mut tab_rc,
                                            DT_CENTER
                                                | DT_VCENTER
                                                | DT_SINGLELINE
                                                | DT_NOPREFIX,
                                        );
                                    }
                                }
                            }

                            if has_footer {
                                let bar_h = if has_tabs {
                                    scale_px(TAB_BAR_HEIGHT, dpi)
                                } else {
                                    footer_h
                                };
                                let mut foot_rc = RECT {
                                    left: rc.left + sep_inset,
                                    top: sep_y + scale_px(2, dpi),
                                    right: rc.right - sep_inset,
                                    bottom: sep_y + scale_px(2, dpi) + bar_h,
                                };
                                SelectObject(hdc, small_font);
                                SetTextColor(hdc, foot_c);
                                let mut foot_w =
                                    to_wide(&format!("{} / {}", page_idx + 1, total_pages));
                                let foot_len = foot_w.len().saturating_sub(1);
                                let _ = DrawTextW(
                                    hdc,
                                    &mut foot_w[..foot_len],
                                    &mut foot_rc,
                                    DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                                );
                            }
                        }
                    }
                }
            }

            SelectObject(hdc, old_font);
            SelectObject(hdc, old_pen);
            SelectObject(hdc, old_brush);
            let _ = DeleteObject(bg_brush);
            let _ = DeleteObject(border_pen);
            let _ = DeleteObject(div_pen);
            let _ = DeleteObject(null_pen);
            let _ = DeleteObject(sel_brush);
            let _ = DeleteObject(hover_brush);
            let _ = DeleteObject(badge_brush);
            let _ = DeleteObject(tab_active_brush);
            let _ = DeleteObject(main_font);
            let _ = DeleteObject(bold_font);
            let _ = DeleteObject(small_font);
            let _ = DeleteObject(small_bold_font);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
