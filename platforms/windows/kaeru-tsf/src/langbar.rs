//! Windows 11 Taskbar IME Tray Icon (`GUID_LBI_INPUTMODE`) & Settings Launcher.
//!
//! - Displays a crisp `あ` / `A` indicator on the Windows 11 taskbar when Kaeru IME is active.
//! - Left-click toggles Kana ↔ Direct mode via the shared FSM (`ToggleDirectMode`).
//! - Right-click opens the native taskbar IME menu with:
//!     * ひらがな (あ)
//!     * 直接入力 (A)
//!     * Kaeru IME 設定...  (launches `kaeru-settings.exe`)
use crate::registration::CLSID_KAERU_TSF;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use windows::core::{implement, BSTR, GUID, IUnknown, Interface, PCWSTR, Result as WinResult};
use windows::Win32::Foundation::{
    BOOL, COLORREF, E_INVALIDARG, E_NOINTERFACE, POINT, RECT,
};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject,
    DrawTextW, GdiFlush, SelectObject, SetBkMode, SetTextColor, ANTIALIASED_QUALITY, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH,
    DIB_RGB_COLORS, DT_CENTER, DT_SINGLELINE, DT_VCENTER, FF_SWISS, FW_BOLD, HBITMAP,
    OUT_DEFAULT_PRECIS, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::UI::TextServices::{
    ITfLangBarItem, ITfLangBarItemButton, ITfLangBarItemButton_Impl, ITfLangBarItemSink,
    ITfLangBarItem_Impl, ITfMenu, ITfSource, ITfSource_Impl, TfLBIClick, GUID_LBI_INPUTMODE,
    TF_LANGBARITEMINFO, TF_LBI_CLK_LEFT, TF_LBI_ICON, TF_LBI_STATUS, TF_LBI_STATUS_DISABLED,
    TF_LBI_STYLE_BTN_BUTTON, TF_LBI_STYLE_SHOWNINTRAY, TF_LBI_TEXT, TF_LBI_TOOLTIP,
    TF_LBMENUF_RADIOCHECKED, TF_LBMENUF_SEPARATOR,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, GetSystemMetrics, HICON, ICONINFO, SM_CXSMICON,
};

const MENU_ID_HIRAGANA: u32 = 1;
const MENU_ID_DIRECT: u32 = 2;
const MENU_ID_SETTINGS: u32 = 10;

/// Launches `kaeru-settings.exe` from the install directory beside `kaeru_tsf.dll`,
/// falling back to `C:\ProgramData\KaeruIME\kaeru-settings.exe`.
pub fn launch_kaeru_settings() {
    let mut candidates: Vec<PathBuf> = Vec::new();
    let mut buf = [0u16; 1024];
    let len = unsafe { GetModuleFileNameW(crate::dll_hinstance(), &mut buf) } as usize;
    if len > 0 {
        let dll = PathBuf::from(String::from_utf16_lossy(&buf[..len]));
        if let Some(dir) = dll.parent() {
            candidates.push(dir.join("kaeru-settings.exe"));
        }
    }
    candidates.push(PathBuf::from(r"C:\ProgramData\KaeruIME\kaeru-settings.exe"));

    for path in candidates {
        if path.is_file() {
            let _ = std::process::Command::new(&path).spawn();
            return;
        }
    }
}

/// Reads a Windows 10/11 Personalize theme DWORD (`SystemUsesLightTheme` / `AppsUseLightTheme`).
fn read_personalize_dword(value_name: &str) -> Option<u32> {
    let subkey: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0"
        .encode_utf16()
        .collect();
    let val_w: Vec<u16> = value_name
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut data: u32 = 0;
    let mut size: u32 = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(val_w.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as *mut std::ffi::c_void),
            Some(&mut size),
        )
    };
    if status.is_ok() {
        Some(data)
    } else {
        None
    }
}

/// Returns `true` when the Windows taskbar uses Light theme (requiring dark `あ`/`A` glyph).
pub fn is_taskbar_light_theme() -> bool {
    read_personalize_dword("SystemUsesLightTheme") == Some(1)
}

/// Returns `true` when Windows apps use Dark mode (`AppsUseLightTheme == 0`).
pub fn is_apps_dark_theme() -> bool {
    read_personalize_dword("AppsUseLightTheme") == Some(0)
}

/// Renders a crisp theme-aware glyph icon (`あ` or `A`) for the Windows 11 taskbar:
/// white on dark taskbar, charcoal on light taskbar, with premultiplied alpha coverage
/// and an accurate 1bpp AND-mask so Win11 InputIndicator never turns it into a solid white box.
fn create_glyph_icon(glyph: &str) -> WinResult<HICON> {
    let light_taskbar = is_taskbar_light_theme();
    unsafe {
        let size: i32 = GetSystemMetrics(SM_CXSMICON).clamp(16, 48);
        let size_usize = size as usize;
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let hdc = CreateCompatibleDC(None);
        let hbm_color = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
        let old_bmp = SelectObject(hdc, hbm_color);
        if !bits.is_null() {
            std::slice::from_raw_parts_mut(bits as *mut u32, size_usize * size_usize).fill(0);
        }

        let rc = RECT {
            left: 0,
            top: 0,
            right: size,
            bottom: size,
        };

        let mut face_buf = [0u16; 32];
        for (i, u) in "Yu Gothic UI".encode_utf16().take(31).enumerate() {
            face_buf[i] = u;
        }
        let font_h = -((size * 7) / 8).max(12);
        let hfont = CreateFontW(
            font_h,
            0,
            0,
            0,
            FW_BOLD.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            ANTIALIASED_QUALITY.0 as u32,
            (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
            PCWSTR(face_buf.as_ptr()),
        );
        let old_font = SelectObject(hdc, hfont);
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, COLORREF(0x00FF_FFFF));

        let mut wide: Vec<u16> = glyph.encode_utf16().collect();
        let mut draw_rc = rc;
        DrawTextW(
            hdc,
            &mut wide,
            &mut draw_rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
        let _ = GdiFlush();

        // 1bpp AND-mask: WORD-aligned rows; bit=1 means transparent, bit=0 means opaque stroke.
        let mask_row_bytes = size_usize.div_ceil(16) * 2;
        let mut mask_bits = vec![0xFFu8; mask_row_bytes * size_usize];

        // Convert RGB coverage into crisp premultiplied alpha + stroke AND-mask.
        if !bits.is_null() {
            let pixels = std::slice::from_raw_parts_mut(bits as *mut u32, size_usize * size_usize);
            for y in 0..size_usize {
                for x in 0..size_usize {
                    let px = &mut pixels[y * size_usize + x];
                    let b = (*px & 0xFF) as u8;
                    let g = ((*px >> 8) & 0xFF) as u8;
                    let r = ((*px >> 16) & 0xFF) as u8;
                    let alpha = r.max(g).max(b) as u32;
                    if alpha > 0 {
                        let fg = if light_taskbar {
                            (24 * alpha) / 255
                        } else {
                            alpha
                        };
                        *px = (alpha << 24) | (fg << 16) | (fg << 8) | fg;
                        if alpha >= 64 {
                            mask_bits[y * mask_row_bytes + (x / 8)] &= !(0x80u8 >> (x % 8));
                        }
                    } else {
                        *px = 0;
                    }
                }
            }
        }

        SelectObject(hdc, old_font);
        let _ = DeleteObject(hfont);
        SelectObject(hdc, old_bmp);
        let _ = DeleteDC(hdc);

        let hbm_mask = CreateBitmap(size, size, 1, 1, Some(mask_bits.as_ptr() as *const _));

        let info = ICONINFO {
            fIcon: BOOL(1),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let icon = CreateIconIndirect(&info);
        let _ = DeleteObject(hbm_color);
        let _ = DeleteObject(hbm_mask);
        icon
    }
}

struct LangBarState {
    direct_mode: bool,
    disabled: bool,
    sinks: Vec<(u32, ITfLangBarItemSink)>,
    next_cookie: u32,
    on_set_direct: Rc<dyn Fn(bool)>,
    on_toggle_direct: Rc<dyn Fn()>,
}

#[implement(ITfLangBarItemButton, ITfSource)]
pub struct KaeruLangBarButton {
    state: Rc<RefCell<LangBarState>>,
    _dll_guard: crate::DllObjectGuard,
}

impl KaeruLangBarButton {
    pub fn create(
        initial_direct: bool,
        initial_disabled: bool,
        on_set_direct: Box<dyn Fn(bool)>,
        on_toggle_direct: Box<dyn Fn()>,
    ) -> (ITfLangBarItem, Rc<RefCell<LangBarStateHandle>>) {
        let state = Rc::new(RefCell::new(LangBarState {
            direct_mode: initial_direct,
            disabled: initial_disabled,
            sinks: Vec::new(),
            next_cookie: 1,
            on_set_direct: Rc::from(on_set_direct),
            on_toggle_direct: Rc::from(on_toggle_direct),
        }));
        let handle = Rc::new(RefCell::new(LangBarStateHandle {
            state: Rc::clone(&state),
        }));
        let btn: ITfLangBarItemButton = Self {
            state,
            _dll_guard: crate::DllObjectGuard::new(),
        }
        .into();
        let item: ITfLangBarItem = btn.into();
        (item, handle)
    }
}

/// Handle held by `KaeruTextService` to push authoritative mode & enabled status updates to the taskbar icon.
pub struct LangBarStateHandle {
    state: Rc<RefCell<LangBarState>>,
}

impl LangBarStateHandle {
    pub fn sync_status(&self, direct: bool, disabled: bool) {
        let sinks: Vec<ITfLangBarItemSink> = {
            let Ok(mut st) = self.state.try_borrow_mut() else {
                return;
            };
            if st.direct_mode == direct && st.disabled == disabled {
                return;
            }
            st.direct_mode = direct;
            st.disabled = disabled;
            st.sinks.iter().map(|(_, s)| s.clone()).collect()
        };
        for sink in sinks {
            unsafe {
                let _ = sink.OnUpdate(TF_LBI_ICON | TF_LBI_TEXT | TF_LBI_TOOLTIP | TF_LBI_STATUS);
            }
        }
    }

    pub fn sync_direct_mode(&self, direct: bool) {
        let cur_disabled = self.state.try_borrow().map(|s| s.disabled).unwrap_or(false);
        self.sync_status(direct, cur_disabled);
    }
}

impl ITfLangBarItem_Impl for KaeruLangBarButton_Impl {
    fn GetInfo(&self, pinfo: *mut TF_LANGBARITEMINFO) -> WinResult<()> {
        if pinfo.is_null() {
            return Err(E_INVALIDARG.into());
        }
        let mut desc = [0u16; 32];
        for (i, u) in "Kaeru IME Mode".encode_utf16().take(31).enumerate() {
            desc[i] = u;
        }
        unsafe {
            *pinfo = TF_LANGBARITEMINFO {
                clsidService: CLSID_KAERU_TSF,
                guidItem: GUID_LBI_INPUTMODE,
                dwStyle: TF_LBI_STYLE_SHOWNINTRAY | TF_LBI_STYLE_BTN_BUTTON,
                ulSort: 0,
                szDescription: desc,
            };
        }
        Ok(())
    }

    fn GetStatus(&self) -> WinResult<u32> {
        let disabled = self.state.try_borrow().map(|s| s.disabled).unwrap_or(false);
        Ok(if disabled { TF_LBI_STATUS_DISABLED } else { 0 })
    }

    fn Show(&self, _fshow: BOOL) -> WinResult<()> {
        Ok(())
    }

    fn GetTooltipString(&self) -> WinResult<BSTR> {
        let direct = self.state.try_borrow().map(|s| s.direct_mode).unwrap_or(false);
        let tip = if direct {
            "Kaeru IME (直接入力 / 右クリックで設定)"
        } else {
            "Kaeru IME (ひらがな / 右クリックで設定)"
        };
        Ok(BSTR::from(tip))
    }
}

impl ITfLangBarItemButton_Impl for KaeruLangBarButton_Impl {
    fn OnClick(&self, click: TfLBIClick, _pt: &POINT, _prcarea: *const RECT) -> WinResult<()> {
        if click == TF_LBI_CLK_LEFT {
            let cb = self
                .state
                .try_borrow()
                .ok()
                .map(|s| Rc::clone(&s.on_toggle_direct));
            if let Some(f) = cb {
                f();
            }
        }
        Ok(())
    }

    fn InitMenu(&self, pmenu: Option<&ITfMenu>) -> WinResult<()> {
        let Some(menu) = pmenu else {
            return Ok(());
        };
        let direct = self.state.try_borrow().map(|s| s.direct_mode).unwrap_or(false);
        let hira_w: Vec<u16> = "ひらがな (あ)".encode_utf16().collect();
        let direct_w: Vec<u16> = "直接入力 (A)".encode_utf16().collect();
        let settings_w: Vec<u16> = "Kaeru IME 設定...".encode_utf16().collect();
        unsafe {
            let _ = menu.AddMenuItem(
                MENU_ID_HIRAGANA,
                if !direct { TF_LBMENUF_RADIOCHECKED } else { 0 },
                HBITMAP::default(),
                HBITMAP::default(),
                &hira_w,
                std::ptr::null_mut(),
            );
            let _ = menu.AddMenuItem(
                MENU_ID_DIRECT,
                if direct { TF_LBMENUF_RADIOCHECKED } else { 0 },
                HBITMAP::default(),
                HBITMAP::default(),
                &direct_w,
                std::ptr::null_mut(),
            );
            let _ = menu.AddMenuItem(
                0,
                TF_LBMENUF_SEPARATOR,
                HBITMAP::default(),
                HBITMAP::default(),
                &[],
                std::ptr::null_mut(),
            );
            let _ = menu.AddMenuItem(
                MENU_ID_SETTINGS,
                0,
                HBITMAP::default(),
                HBITMAP::default(),
                &settings_w,
                std::ptr::null_mut(),
            );
        }
        Ok(())
    }

    fn OnMenuSelect(&self, wid: u32) -> WinResult<()> {
        match wid {
            MENU_ID_HIRAGANA | MENU_ID_DIRECT => {
                let target_direct = wid == MENU_ID_DIRECT;
                let cb = self
                    .state
                    .try_borrow()
                    .ok()
                    .map(|s| Rc::clone(&s.on_set_direct));
                if let Some(f) = cb {
                    f(target_direct);
                }
            }
            MENU_ID_SETTINGS => {
                launch_kaeru_settings();
            }
            _ => {}
        }
        Ok(())
    }

    fn GetIcon(&self) -> WinResult<HICON> {
        let direct = self.state.try_borrow().map(|s| s.direct_mode).unwrap_or(false);
        create_glyph_icon(if direct { "A" } else { "あ" })
    }

    fn GetText(&self) -> WinResult<BSTR> {
        let direct = self.state.try_borrow().map(|s| s.direct_mode).unwrap_or(false);
        Ok(BSTR::from(if direct { "A" } else { "あ" }))
    }
}

impl ITfSource_Impl for KaeruLangBarButton_Impl {
    fn AdviseSink(&self, riid: *const GUID, punk: Option<&IUnknown>) -> WinResult<u32> {
        if riid.is_null() {
            return Err(E_INVALIDARG.into());
        }
        if unsafe { *riid } != ITfLangBarItemSink::IID {
            return Err(E_NOINTERFACE.into());
        }
        let Some(unk) = punk else {
            return Err(E_INVALIDARG.into());
        };
        let sink: ITfLangBarItemSink = unk.cast()?;
        if let Ok(mut st) = self.state.try_borrow_mut() {
            let cookie = st.next_cookie;
            st.next_cookie = st.next_cookie.wrapping_add(1).max(1);
            st.sinks.push((cookie, sink));
            return Ok(cookie);
        }
        Err(E_INVALIDARG.into())
    }

    fn UnadviseSink(&self, dwcookie: u32) -> WinResult<()> {
        if let Ok(mut st) = self.state.try_borrow_mut() {
            let before = st.sinks.len();
            st.sinks.retain(|(c, _)| *c != dwcookie);
            if st.sinks.len() != before {
                return Ok(());
            }
        }
        Err(E_INVALIDARG.into())
    }
}
