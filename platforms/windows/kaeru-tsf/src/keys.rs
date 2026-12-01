//! Pure Win32 VK -> OS-agnostic `(ImeKey, ImeModifiers)` translator.
//!
//! Zero X11/IBus constants and zero IME state-machine logic live here: this module only
//! converts native Windows keyboard events into `kaeru_engine::{ImeKey, ImeModifiers}`.
use kaeru_engine::{ImeKey, ImeModifiers, KanaTransform};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, GetKeyboardState, ToUnicode, VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_CONVERT,
    VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F10, VK_F6, VK_F7, VK_F8, VK_F9, VK_HOME, VK_KANJI,
    VK_LEFT, VK_LWIN, VK_MENU, VK_NEXT, VK_NONCONVERT, VK_NUMPAD0, VK_NUMPAD9, VK_OEM_AUTO,
    VK_OEM_COPY, VK_OEM_ENLW, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_RWIN, VK_SHIFT, VK_SPACE, VK_TAB,
    VK_UP,
};

fn is_down(vk: VIRTUAL_KEY) -> bool {
    unsafe { (GetKeyState(vk.0 as i32) as u16 & 0x8000) != 0 }
}

pub fn translate_win32_key(wparam: usize, lparam: isize) -> (ImeKey, ImeModifiers) {
    let vk = VIRTUAL_KEY((wparam & 0xffff) as u16);
    let scan_code = ((lparam >> 16) & 0xff) as u32;

    let shift = is_down(VK_SHIFT);
    let ctrl = is_down(VK_CONTROL);
    let alt = is_down(VK_MENU);
    let win_key = is_down(VK_LWIN) || is_down(VK_RWIN);

    let mods = ImeModifiers {
        shift,
        ctrl,
        alt,
        super_or_meta: win_key,
        is_release: false,
    };

    // 1. Special / navigation / Japanese IME keys
    let special = match vk {
        VK_SPACE => Some(ImeKey::Space),
        VK_RETURN => Some(ImeKey::Enter),
        VK_BACK => Some(ImeKey::Backspace),
        VK_DELETE => Some(ImeKey::Delete),
        VK_ESCAPE => Some(ImeKey::Escape),
        VK_TAB => Some(if shift { ImeKey::BackTab } else { ImeKey::Tab }),
        VK_LEFT => Some(ImeKey::Left),
        VK_RIGHT => Some(ImeKey::Right),
        VK_UP => Some(ImeKey::Up),
        VK_DOWN => Some(ImeKey::Down),
        VK_PRIOR => Some(ImeKey::PageUp),
        VK_NEXT => Some(ImeKey::PageDown),
        VK_HOME => Some(ImeKey::Home),
        VK_END => Some(ImeKey::End),
        VK_F6 => Some(ImeKey::FnKana(KanaTransform::Hiragana)),
        VK_F7 => Some(ImeKey::FnKana(KanaTransform::Katakana)),
        VK_F8 => Some(ImeKey::FnKana(KanaTransform::HalfwidthKatakana)),
        VK_F9 => Some(ImeKey::FnKana(KanaTransform::FullwidthAscii)),
        VK_F10 => Some(ImeKey::FnKana(KanaTransform::HalfwidthAscii)),
        VK_KANJI | VK_OEM_AUTO | VK_OEM_ENLW => Some(ImeKey::ToggleDirectMode),
        VK_NONCONVERT => Some(ImeKey::SwitchDirectMode),
        VK_CONVERT => Some(ImeKey::Convert),
        VK_OEM_COPY => Some(ImeKey::SwitchKanaMode),
        _ => None,
    };
    if let Some(key) = special {
        return (key, mods);
    }

    // 2. Numpad digits -> Char('0'..'9') (never hijack candidate DigitSelect)
    if vk.0 >= VK_NUMPAD0.0 && vk.0 <= VK_NUMPAD9.0 {
        let digit = (b'0' + (vk.0 - VK_NUMPAD0.0) as u8) as char;
        return (ImeKey::Char(digit), mods);
    }

    // 3. Ctrl/Alt + ASCII letter (ToUnicode produces control codes < 0x20 when Ctrl is held)
    if (ctrl || alt) && (0x41..=0x5A).contains(&vk.0) {
        let base = (vk.0 as u8) as char;
        let ch = if shift {
            base
        } else {
            base.to_ascii_lowercase()
        };
        return (ImeKey::Char(ch), mods);
    }
    // Alt+` (US keyboard Kana toggle)
    if alt && !ctrl && vk.0 == 0xC0 {
        return (ImeKey::Char('`'), mods);
    }

    // 4. Layout-accurate printable ASCII via Win32 `ToUnicode` (handles JIS 106/109 & US layouts)
    let mut kb_state = [0u8; 256];
    let mut utf16 = [0u16; 4];
    if unsafe { GetKeyboardState(&mut kb_state).is_ok() } {
        // Clear Ctrl/Alt bits so ToUnicode resolves the actual printable symbol cleanly
        kb_state[VK_CONTROL.0 as usize] = 0;
        kb_state[VK_MENU.0 as usize] = 0;
        // wFlags = 0x4 (Win10 1607+): do not modify internal Win32 dead-key keyboard state!
        let n = unsafe { ToUnicode(vk.0 as u32, scan_code, Some(&kb_state), &mut utf16, 0x4) };
        if n == 1 {
            if let Some(ch) = char::from_u32(utf16[0] as u32) {
                if ch.is_ascii_graphic() {
                    let key = if !shift
                        && ('1'..='8').contains(&ch)
                        && (0x31..=0x38).contains(&vk.0)
                    {
                        ImeKey::DigitSelect((ch as u8 - b'1') as usize, ch)
                    } else {
                        ImeKey::Char(ch)
                    };
                    return (key, mods);
                }
            }
        }
    }

    (ImeKey::Other, mods)
}
