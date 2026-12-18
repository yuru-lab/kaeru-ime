//! Windows 11 Taskbar IME Tray Icon (`GUID_LBI_INPUTMODE`) & Settings Launcher.
//!
//! - Displays a crisp `あ` / `A` indicator on the Windows 11 taskbar when Kaeru IME is active.
//! - Left-click toggles Kana ↔ Direct mode via the shared FSM (`ToggleDirectMode`).
//! - Right-click opens the native taskbar IME menu with:
//!     * ひらがな (あ)
//!     * 直接入力 (A)
//!     * ライブ変換
//!     * Kaeru IME 設定...  (launches `kaeru-settings.exe`)
use crate::menu::{self, Mark, DIRECT, HIRAGANA, LIVE_OFF, LIVE_ON, SETTINGS};
use crate::registration::CLSID_KAERU_TSF;
use std::cell::RefCell;
use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::Duration;
use windows::core::{
    implement, w, IUnknown, Interface, Owned, Result as WinResult, BSTR, GUID, HSTRING, PCWSTR,
};
use windows::Win32::Foundation::{
    BOOL, COLORREF, E_FAIL, E_INVALIDARG, E_NOINTERFACE, LPARAM, POINT, RECT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject,
    DrawTextW, GdiFlush, SelectObject, SetBkMode, SetTextColor, ANTIALIASED_QUALITY, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS,
    DT_CENTER, DT_SINGLELINE, DT_VCENTER, FF_SWISS, FW_BOLD, HBITMAP, OUT_DEFAULT_PRECIS,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
use windows::Win32::UI::TextServices::{
    ITfLangBarItem, ITfLangBarItemButton, ITfLangBarItemButton_Impl, ITfLangBarItemSink,
    ITfLangBarItem_Impl, ITfMenu, ITfSource, ITfSource_Impl, TfLBIClick, GUID_LBI_INPUTMODE,
    TF_LANGBARITEMINFO, TF_LBI_CLK_LEFT, TF_LBI_CLK_RIGHT, TF_LBI_ICON, TF_LBI_STATUS,
    TF_LBI_STATUS_DISABLED, TF_LBI_STYLE_BTN_BUTTON, TF_LBI_STYLE_SHOWNINTRAY, TF_LBI_TEXT,
    TF_LBI_TOOLTIP, TF_LBMENUF_CHECKED, TF_LBMENUF_GRAYED, TF_LBMENUF_RADIOCHECKED,
    TF_LBMENUF_SEPARATOR,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CheckMenuRadioItem, CreateIconIndirect, CreatePopupMenu, CreateWindowExW,
    DestroyWindow, GetSystemMetrics, MessageBoxW, PostMessageW, SetForegroundWindow,
    TrackPopupMenu, HICON, ICONINFO, MB_ICONWARNING, MF_CHECKED, MF_GRAYED, MF_SEPARATOR,
    MF_STRING, SM_CXSMICON, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_NULL,
    WS_EX_TOOLWINDOW, WS_POPUP,
};

const SETTINGS_TIMEOUT: Duration = Duration::from_millis(500);

fn settings_command() -> io::Result<Command> {
    let mut buf = vec![0u16; 32768];
    let len = unsafe { GetModuleFileNameW(crate::dll_hinstance(), &mut buf) } as usize;
    if len == 0 || len >= buf.len() {
        return Err(io::Error::last_os_error());
    }
    let dll = PathBuf::from(OsString::from_wide(&buf[..len]));
    let dir = dll
        .parent()
        .filter(|dir| dir.is_absolute())
        .ok_or(io::ErrorKind::InvalidData)?;
    let mut cmd = Command::new(dir.join("kaeru-settings.exe"));
    cmd.current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    Ok(cmd)
}

pub fn launch_kaeru_settings() -> WinResult<()> {
    // A stuck preference read must not block the shortcut.
    menu::bounded(&menu::LAUNCH, SETTINGS_TIMEOUT, || {
        settings_command()?.spawn().map(|_| ())
    })
    .map_err(|err| {
        warn(w!(
            "設定画面の起動を確認できません。スタートメニューから Kaeru IME 設定を開いてください。"
        ));
        err.into()
    })
}

fn warn(message: PCWSTR) {
    unsafe {
        MessageBoxW(None, message, w!("Kaeru IME"), MB_ICONWARNING);
    }
}

fn live_conversion(target: Option<bool>) -> io::Result<bool> {
    menu::bounded(&menu::PREFERENCE, SETTINGS_TIMEOUT, move || {
        let exit = settings_command()?
            .arg(menu::argument(target))
            .status()?
            .code();
        menu::confirmed(target, exit).ok_or(io::ErrorKind::InvalidData.into())
    })
}

// A button gets OnClick instead of InitMenu. Own the popup on this thread so the
// foreground app never receives menu commands or needs to handle dismissal.
fn show_popup(pt: &POINT, direct: bool) -> WinResult<u32> {
    let rows = menu::items(direct, live_conversion(None).ok());
    unsafe {
        let menu = Owned::new(CreatePopupMenu()?);
        for (id, mark, label) in rows {
            let flags = match mark {
                Mark::Checked => MF_CHECKED,
                Mark::Disabled => MF_GRAYED,
                Mark::Separator => MF_SEPARATOR,
                Mark::Radio | Mark::None => MF_STRING,
            };
            AppendMenuW(*menu, flags, id as usize, &HSTRING::from(label))?;
        }
        CheckMenuRadioItem(
            *menu,
            HIRAGANA,
            DIRECT,
            if direct { DIRECT } else { HIRAGANA },
            0,
        )?;
        let owner = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            w!("STATIC"),
            None,
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            crate::dll_hinstance(),
            None,
        )?;
        if !SetForegroundWindow(owner).as_bool() {
            DestroyWindow(owner)?;
            return Err(E_FAIL.into());
        }
        let selected = TrackPopupMenu(
            *menu,
            TPM_NONOTIFY | TPM_RETURNCMD | TPM_RIGHTBUTTON,
            pt.x,
            pt.y,
            0,
            owner,
            None,
        );
        // TrackPopupMenu requires a queued message before the next tray click.
        let _ = PostMessageW(None, WM_NULL, WPARAM(0), LPARAM(0));
        DestroyWindow(owner)?;
        Ok(selected.0 as u32)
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

impl KaeruLangBarButton_Impl {
    fn direct_mode(&self) -> bool {
        self.state
            .try_borrow()
            .map(|s| s.direct_mode)
            .unwrap_or(false)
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
        let direct = self.direct_mode();
        let tip = if direct {
            "Kaeru IME (直接入力 / 右クリックで設定)"
        } else {
            "Kaeru IME (ひらがな / 右クリックで設定)"
        };
        Ok(BSTR::from(tip))
    }
}

impl ITfLangBarItemButton_Impl for KaeruLangBarButton_Impl {
    fn OnClick(&self, click: TfLBIClick, pt: &POINT, _prcarea: *const RECT) -> WinResult<()> {
        if click == TF_LBI_CLK_LEFT {
            let cb = self
                .state
                .try_borrow()
                .ok()
                .map(|s| Rc::clone(&s.on_toggle_direct));
            if let Some(f) = cb {
                f();
            }
        } else if click == TF_LBI_CLK_RIGHT {
            return self.OnMenuSelect(show_popup(pt, self.direct_mode())?);
        }
        Ok(())
    }

    fn InitMenu(&self, pmenu: Option<&ITfMenu>) -> WinResult<()> {
        let Some(menu) = pmenu else {
            return Ok(());
        };
        let direct = self.direct_mode();
        for (id, mark, label) in menu::items(direct, live_conversion(None).ok()) {
            let flags = match mark {
                Mark::Radio => TF_LBMENUF_RADIOCHECKED,
                Mark::Checked => TF_LBMENUF_CHECKED,
                Mark::Disabled => TF_LBMENUF_GRAYED,
                Mark::Separator => TF_LBMENUF_SEPARATOR,
                Mark::None => 0,
            };
            unsafe {
                menu.AddMenuItem(
                    id,
                    flags,
                    HBITMAP::default(),
                    HBITMAP::default(),
                    &label.encode_utf16().collect::<Vec<_>>(),
                    std::ptr::null_mut(),
                )?;
            }
        }
        Ok(())
    }

    fn OnMenuSelect(&self, wid: u32) -> WinResult<()> {
        match wid {
            HIRAGANA | DIRECT => {
                let target_direct = wid == DIRECT;
                let cb = self
                    .state
                    .try_borrow()
                    .ok()
                    .map(|s| Rc::clone(&s.on_set_direct));
                if let Some(f) = cb {
                    f(target_direct);
                }
            }
            LIVE_ON | LIVE_OFF => {
                if let Err(err) = live_conversion(Some(wid == LIVE_ON)) {
                    warn(w!(
                        "ライブ変換の保存結果を確認できません。設定で変換方式を確認してください。"
                    ));
                    return Err(err.into());
                }
            }
            SETTINGS => return launch_kaeru_settings(),
            _ => {}
        }
        Ok(())
    }

    fn GetIcon(&self) -> WinResult<HICON> {
        let direct = self.direct_mode();
        create_glyph_icon(if direct { "A" } else { "あ" })
    }

    fn GetText(&self) -> WinResult<BSTR> {
        let direct = self.direct_mode();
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
