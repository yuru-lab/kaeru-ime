//! Lightweight, non-activating native Win32 candidate popup window + live-conversion poll timer.
//!
//! Uses `WS_POPUP | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW` so it floats cleanly
//! below the text caret in any Windows 11 app without ever stealing keyboard focus!
use crate::pipe_client::LookupView;
use std::cell::RefCell;
use std::os::windows::ffi::OsStrExt;
use std::rc::Rc;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, CreatePen, CreateSolidBrush, DeleteObject, DrawTextW, EndPaint,
    FillRect, GetMonitorInfoW, InvalidateRect, MonitorFromPoint, RoundRect, SelectObject,
    SetBkMode, SetTextColor, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
    DEFAULT_PITCH, DT_LEFT, DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, FF_SWISS, FW_NORMAL,
    FW_SEMIBOLD, HFONT, MONITORINFO, MONITOR_DEFAULTTONEAREST, OUT_DEFAULT_PRECIS, PAINTSTRUCT,
    PS_SOLID, TRANSPARENT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, KillTimer,
    RegisterClassExW, SetTimer, SetWindowLongPtrW, SetWindowPos, ShowWindow, CS_DROPSHADOW,
    CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HWND_TOPMOST, MA_NOACTIVATE, SWP_NOACTIVATE,
    SWP_NOOWNERZORDER, SWP_SHOWWINDOW, SW_HIDE, WM_ERASEBKGND, WM_LBUTTONDOWN, WM_MOUSEACTIVATE,
    WM_MOUSEWHEEL, WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    WS_EX_TOPMOST, WS_POPUP,
};

const POPUP_CLASS_NAME: &str = "KaeruImeCandidatePopupV2";
const TIMER_POLL_ID: usize = 1;
const ROW_HEIGHT: i32 = 30;
const PAD_X: i32 = 10;
const PAD_Y: i32 = 6;
const FOOTER_HEIGHT: i32 = 22;

#[derive(Default)]
struct PopupState {
    lookup: LookupView,
    on_poll: Option<Box<dyn Fn()>>,
    on_click: Option<Box<dyn Fn(usize)>>,
    on_page: Option<Box<dyn Fn(isize)>>,
}

pub struct CandidatePopup {
    hwnd: HWND,
    state: Rc<RefCell<PopupState>>,
}

impl Drop for CandidatePopup {
    fn drop(&mut self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_POLL_ID);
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

impl CandidatePopup {
    pub fn create(
        on_poll: Box<dyn Fn()>,
        on_click: Box<dyn Fn(usize)>,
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
                on_poll: Some(on_poll),
                on_click: Some(on_click),
                on_page: Some(on_page),
            }));
            let raw = Rc::into_raw(Rc::clone(&state));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, raw as isize);

            Some(Self { hwnd, state })
        }
    }

    pub fn set_poll_timer(&self, ms: Option<u32>) {
        if self.hwnd.0.is_null() {
            return;
        }
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_POLL_ID);
            if let Some(delay) = ms {
                let _ = SetTimer(self.hwnd, TIMER_POLL_ID, delay.max(15), None);
            }
        }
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

        let width = ((max_chars as i32) * 16 + 76).clamp(190, 420);
        let height = PAD_Y * 2 + (visible_count as i32) * ROW_HEIGHT + FOOTER_HEIGHT;

        if let Ok(mut st) = self.state.try_borrow_mut() {
            st.lookup = lookup.clone();
        }

        let (mut x, mut y) = if let Some(rc) = anchor {
            (rc.left, rc.bottom + 4)
        } else {
            (120, 120)
        };

        // Clamp cleanly inside current monitor work area
        unsafe {
            let mon = MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST);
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
                        y = (rc.top - height - 4).max(work.top);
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
            if wparam.0 == TIMER_POLL_ID {
                let _ = KillTimer(hwnd, TIMER_POLL_ID);
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<PopupState>;
                if !ptr.is_null() {
                    let cb = (*ptr).try_borrow().ok().and_then(|st| {
                        st.on_poll.as_ref().map(|f| f as *const dyn Fn())
                    });
                    if let Some(f) = cb {
                        (*f)();
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
            if y >= PAD_Y {
                let row = ((y - PAD_Y) / ROW_HEIGHT) as usize;
                let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<PopupState>;
                if !ptr.is_null() {
                    let cb = (*ptr).try_borrow().ok().and_then(|st| {
                        st.on_click.as_ref().map(|f| f as *const dyn Fn(usize))
                    });
                    if let Some(f) = cb {
                        (*f)(row);
                    }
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
                    st.on_page.as_ref().map(|f| f as *const dyn Fn(isize))
                });
                if let Some(f) = cb {
                    (*f)(page_delta);
                }
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = windows::Win32::UI::WindowsAndMessaging::GetClientRect(hwnd, &mut rc);

            // Clean light card background + subtle border
            let bg_brush = CreateSolidBrush(rgb(252, 253, 252));
            let border_pen = CreatePen(PS_SOLID, 1, rgb(210, 220, 214));
            let sel_brush = CreateSolidBrush(rgb(225, 245, 234));
            let sel_pen = CreatePen(PS_SOLID, 1, rgb(76, 175, 120));

            FillRect(hdc, &rc, bg_brush);
            let old_pen = SelectObject(hdc, border_pen);
            let old_brush = SelectObject(hdc, bg_brush);
            let _ = RoundRect(hdc, rc.left, rc.top, rc.right, rc.bottom, 10, 10);
            SetBkMode(hdc, TRANSPARENT);

            let main_font = make_font(-16, false);
            let bold_font = make_font(-16, true);
            let small_font = make_font(-12, false);

            let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<PopupState>;
            if !ptr.is_null() {
                if let Ok(st) = (*ptr).try_borrow() {
                    let lk = &st.lookup;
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
                        let top = PAD_Y + (row as i32) * ROW_HEIGHT;
                        let mut row_rc = RECT {
                            left: rc.left + 5,
                            top,
                            right: rc.right - 5,
                            bottom: top + ROW_HEIGHT - 2,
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
                                6,
                                6,
                            );
                        }
                        let mut num_rc = RECT {
                            left: row_rc.left + PAD_X,
                            top: row_rc.top,
                            right: row_rc.left + PAD_X + 20,
                            bottom: row_rc.bottom,
                        };
                        SelectObject(hdc, small_font);
                        SetTextColor(
                            hdc,
                            if is_sel {
                                rgb(22, 128, 72)
                            } else {
                                rgb(130, 142, 136)
                            },
                        );
                        let mut num_w = to_wide(&format!("{}", row + 1));
                        let num_len = num_w.len().saturating_sub(1);
                        let _ = DrawTextW(
                            hdc,
                            &mut num_w[..num_len],
                            &mut num_rc,
                            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
                        );

                        row_rc.left += PAD_X + 22;
                        row_rc.right -= PAD_X;
                        SelectObject(hdc, if is_sel { bold_font } else { main_font });
                        SetTextColor(
                            hdc,
                            if is_sel {
                                rgb(15, 42, 28)
                            } else {
                                rgb(30, 36, 33)
                            },
                        );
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
                        left: rc.left + PAD_X + 4,
                        top: rc.bottom - FOOTER_HEIGHT,
                        right: rc.right - PAD_X,
                        bottom: rc.bottom - 2,
                    };
                    SelectObject(hdc, small_font);
                    SetTextColor(hdc, rgb(120, 132, 126));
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
