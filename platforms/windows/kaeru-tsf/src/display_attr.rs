//! Windows TSF Display Attribute Provider (`ITfDisplayAttributeProvider`) for native
//! composition underlines (identical to MS-IME / Google Japanese Input):
//! - Composing (未変換): dotted underline (`TF_LS_DOT`, `TF_ATTR_INPUT`)
//! - Converting focused bunsetsu (注目文節): bold solid underline (`TF_LS_SOLID`, `fBoldLine = true`)
//! - Converting other bunsetsu (非注目文節): thin solid underline (`TF_LS_SOLID`, `fBoldLine = false`)
use std::cell::Cell;
use std::ffi::c_void;
use windows::core::{implement, BSTR, GUID, HRESULT, PCSTR, PCWSTR, Result as WinResult, VARIANT};
use windows::Win32::Foundation::{BOOL, COLORREF, E_INVALIDARG, S_FALSE, S_OK};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::UI::TextServices::{
    CLSID_TF_CategoryMgr, IEnumTfDisplayAttributeInfo, IEnumTfDisplayAttributeInfo_Impl,
    ITfCategoryMgr, ITfContext, ITfDisplayAttributeInfo, ITfDisplayAttributeInfo_Impl, ITfRange,
    GUID_PROP_ATTRIBUTE, TF_ANCHOR_END, TF_ANCHOR_START, TF_ATTR_CONVERTED, TF_ATTR_INPUT,
    TF_ATTR_OTHER, TF_ATTR_TARGET_CONVERTED, TF_CT_COLORREF, TF_CT_NONE, TF_DA_ATTR_INFO,
    TF_DA_COLOR, TF_DA_COLOR_0, TF_DA_LINESTYLE, TF_DISPLAYATTRIBUTE, TF_LS_DOT, TF_LS_NONE,
    TF_LS_SOLID,
};

pub const GUID_ATTR_INPUT: GUID = GUID::from_u128(0x7e4a_1b82_0001_4f61_b2a5_3c8e_7f10_29a1);
pub const GUID_ATTR_TARGET_CONVERTED: GUID =
    GUID::from_u128(0x7e4a_1b82_0002_4f61_b2a5_3c8e_7f10_29a1);
pub const GUID_ATTR_CONVERTED: GUID = GUID::from_u128(0x7e4a_1b82_0003_4f61_b2a5_3c8e_7f10_29a1);
pub const GUID_ATTR_GHOST: GUID = GUID::from_u128(0x7e4a_1b82_0004_4f61_b2a5_3c8e_7f10_29a1);

fn color_none() -> TF_DA_COLOR {
    TF_DA_COLOR {
        r#type: TF_CT_NONE,
        ..Default::default()
    }
}

fn color_rgb(rgb_ref: u32) -> TF_DA_COLOR {
    TF_DA_COLOR {
        r#type: TF_CT_COLORREF,
        Anonymous: TF_DA_COLOR_0 {
            cr: COLORREF(rgb_ref),
        },
    }
}

fn make_attr(ls_style: TF_DA_LINESTYLE, bold: bool, b_attr: TF_DA_ATTR_INFO) -> TF_DISPLAYATTRIBUTE {
    TF_DISPLAYATTRIBUTE {
        crText: color_none(),
        crBk: color_none(),
        lsStyle: ls_style,
        fBoldLine: BOOL(if bold { 1 } else { 0 }),
        crLine: color_none(),
        bAttr: b_attr,
    }
}

#[derive(Clone, Copy)]
struct AttrSpec {
    guid: GUID,
    desc: &'static str,
    da: TF_DISPLAYATTRIBUTE,
}

fn all_specs() -> [AttrSpec; 4] {
    [
        AttrSpec {
            guid: GUID_ATTR_INPUT,
            desc: "Kaeru IME Input",
            da: make_attr(TF_LS_DOT, false, TF_ATTR_INPUT),
        },
        AttrSpec {
            guid: GUID_ATTR_TARGET_CONVERTED,
            desc: "Kaeru IME Target Converted",
            da: make_attr(TF_LS_SOLID, true, TF_ATTR_TARGET_CONVERTED),
        },
        AttrSpec {
            guid: GUID_ATTR_CONVERTED,
            desc: "Kaeru IME Converted",
            da: make_attr(TF_LS_SOLID, false, TF_ATTR_CONVERTED),
        },
        AttrSpec {
            guid: GUID_ATTR_GHOST,
            desc: "Kaeru IME Ghost Prediction",
            da: TF_DISPLAYATTRIBUTE {
                crText: color_rgb(0x0088_8888),
                crBk: color_none(),
                lsStyle: TF_LS_NONE,
                fBoldLine: BOOL(0),
                crLine: color_none(),
                bAttr: TF_ATTR_OTHER,
            },
        },
    ]
}

#[implement(ITfDisplayAttributeInfo)]
struct KaeruDisplayAttributeInfo {
    spec: AttrSpec,
    current: Cell<TF_DISPLAYATTRIBUTE>,
    _dll_guard: crate::DllObjectGuard,
}

impl KaeruDisplayAttributeInfo {
    fn from_spec(spec: AttrSpec) -> ITfDisplayAttributeInfo {
        Self {
            spec,
            current: Cell::new(spec.da),
            _dll_guard: crate::DllObjectGuard::new(),
        }
        .into()
    }
}

impl ITfDisplayAttributeInfo_Impl for KaeruDisplayAttributeInfo_Impl {
    fn GetGUID(&self) -> WinResult<GUID> {
        Ok(self.spec.guid)
    }

    fn GetDescription(&self) -> WinResult<BSTR> {
        Ok(BSTR::from(self.spec.desc))
    }

    fn GetAttributeInfo(&self, pda: *mut TF_DISPLAYATTRIBUTE) -> WinResult<()> {
        if pda.is_null() {
            return Err(E_INVALIDARG.into());
        }
        unsafe {
            *pda = self.current.get();
        }
        Ok(())
    }

    fn SetAttributeInfo(&self, pda: *const TF_DISPLAYATTRIBUTE) -> WinResult<()> {
        if pda.is_null() {
            return Err(E_INVALIDARG.into());
        }
        self.current.set(unsafe { *pda });
        Ok(())
    }

    fn Reset(&self) -> WinResult<()> {
        self.current.set(self.spec.da);
        Ok(())
    }
}

#[implement(IEnumTfDisplayAttributeInfo)]
struct KaeruEnumDisplayAttributeInfo {
    index: Cell<usize>,
    _dll_guard: crate::DllObjectGuard,
}

impl IEnumTfDisplayAttributeInfo_Impl for KaeruEnumDisplayAttributeInfo_Impl {
    fn Clone(&self) -> WinResult<IEnumTfDisplayAttributeInfo> {
        Ok(KaeruEnumDisplayAttributeInfo {
            index: Cell::new(self.index.get()),
            _dll_guard: crate::DllObjectGuard::new(),
        }
        .into())
    }

    fn Next(
        &self,
        ulcount: u32,
        rginfo: *mut Option<ITfDisplayAttributeInfo>,
        pcfetched: *mut u32,
    ) -> WinResult<()> {
        if rginfo.is_null() && ulcount > 0 {
            return Err(E_INVALIDARG.into());
        }
        let specs = all_specs();
        let mut idx = self.index.get();
        let mut fetched = 0u32;
        while fetched < ulcount && idx < specs.len() {
            unsafe {
                *rginfo.add(fetched as usize) = Some(KaeruDisplayAttributeInfo::from_spec(specs[idx]));
            }
            idx += 1;
            fetched += 1;
        }
        self.index.set(idx);
        if !pcfetched.is_null() {
            unsafe {
                *pcfetched = fetched;
            }
        }
        if fetched == ulcount {
            S_OK.ok()
        } else {
            Err(S_FALSE.into())
        }
    }

    fn Reset(&self) -> WinResult<()> {
        self.index.set(0);
        Ok(())
    }

    fn Skip(&self, ulcount: u32) -> WinResult<()> {
        let next = self.index.get().saturating_add(ulcount as usize);
        let len = all_specs().len();
        self.index.set(next.min(len));
        if next <= len {
            S_OK.ok()
        } else {
            Err(S_FALSE.into())
        }
    }
}

pub fn enum_display_attributes() -> IEnumTfDisplayAttributeInfo {
    KaeruEnumDisplayAttributeInfo {
        index: Cell::new(0),
        _dll_guard: crate::DllObjectGuard::new(),
    }
    .into()
}

pub fn get_display_attribute_info(guid: GUID) -> WinResult<ITfDisplayAttributeInfo> {
    for spec in all_specs() {
        if spec.guid == guid {
            return Ok(KaeruDisplayAttributeInfo::from_spec(spec));
        }
    }
    Err(E_INVALIDARG.into())
}

/// Registered TSF GUID atoms used to tag composition ranges via `GUID_PROP_ATTRIBUTE`.
#[derive(Clone, Copy, Debug, Default)]
pub struct DisplayAttrAtoms {
    pub input: u32,
    pub target_converted: u32,
    pub converted: u32,
    pub ghost: u32,
}

/// Creates `ITfCategoryMgr` via `msctf.dll!TF_CreateCategoryMgr` (nano-COM, safe under
/// `TF_TMAE_COMLESS` and AppContainer/SearchHost without triggering `CoCreateInstance`),
/// falling back to `CoCreateInstance` only if the export is unavailable.
unsafe fn create_category_mgr() -> Option<ITfCategoryMgr> {
    let mod_name: Vec<u16> = "msctf.dll\0".encode_utf16().collect();
    if let Ok(hmod) = GetModuleHandleW(PCWSTR(mod_name.as_ptr())) {
        if let Some(proc_addr) =
            GetProcAddress(hmod, PCSTR(c"TF_CreateCategoryMgr".as_ptr() as *const u8))
        {
            type CreateCatFn = unsafe extern "system" fn(*mut *mut c_void) -> HRESULT;
            let f: CreateCatFn = std::mem::transmute(proc_addr);
            let mut raw: *mut c_void = std::ptr::null_mut();
            if f(&mut raw).is_ok() && !raw.is_null() {
                // SAFETY: `TF_CreateCategoryMgr` returns an AddRef'd `ITfCategoryMgr` COM pointer.
                return Some(std::mem::transmute::<*mut c_void, ITfCategoryMgr>(raw));
            }
        }
    }
    CoCreateInstance::<_, ITfCategoryMgr>(&CLSID_TF_CategoryMgr, None, CLSCTX_INPROC_SERVER).ok()
}

impl DisplayAttrAtoms {
    pub fn register() -> Self {
        unsafe {
            let Some(cat_mgr) = create_category_mgr() else {
                return Self::default();
            };
            Self {
                input: cat_mgr.RegisterGUID(&GUID_ATTR_INPUT).unwrap_or(0),
                target_converted: cat_mgr
                    .RegisterGUID(&GUID_ATTR_TARGET_CONVERTED)
                    .unwrap_or(0),
                converted: cat_mgr.RegisterGUID(&GUID_ATTR_CONVERTED).unwrap_or(0),
                ghost: cat_mgr.RegisterGUID(&GUID_ATTR_GHOST).unwrap_or(0),
            }
        }
    }

    pub fn clear_range(context: &ITfContext, ec: u32, range: &ITfRange) {
        unsafe {
            if let Ok(prop) = context.GetProperty(&GUID_PROP_ATTRIBUTE) {
                let _ = prop.Clear(ec, range);
            }
        }
    }

    pub fn apply_to_range(
        &self,
        context: &ITfContext,
        ec: u32,
        comp_range: &ITfRange,
        is_converting: bool,
        spans: &[crate::pipe_client::PreeditSpan],
    ) {
        if self.input == 0 && self.target_converted == 0 && self.ghost == 0 {
            return;
        }
        unsafe {
            let Ok(prop) = context.GetProperty(&GUID_PROP_ATTRIBUTE) else {
                return;
            };
            let _ = prop.Clear(ec, comp_range);
            if !spans.is_empty() && spans.iter().all(|s| s.no_underline) {
                // Direct-mode English word composition renders without underline so it looks
                // identical to normal typed text while supporting zero-replacementRange typo fixes.
                return;
            }
            let has_ghost = spans.iter().any(|s| s.ghost);
            let has_no_ul = spans.iter().any(|s| s.no_underline);
            if (!is_converting && !has_ghost && !has_no_ul) || spans.is_empty() {
                if self.input != 0 {
                    let var = VARIANT::from(self.input as i32);
                    let _ = prop.SetValue(ec, comp_range, &var);
                }
                return;
            }
            // Tag each span individually (ghost grey prediction, bold underline on focused bunsetsu, etc.)
            let Ok(span_range) = comp_range.Clone() else {
                return;
            };
            if span_range.Collapse(ec, TF_ANCHOR_START).is_err() {
                return;
            }
            for sp in spans {
                let utf16_len = sp.text.encode_utf16().count() as i32;
                if utf16_len <= 0 {
                    continue;
                }
                let mut shifted = 0i32;
                let _ = span_range.ShiftEnd(ec, utf16_len, &mut shifted, std::ptr::null());
                let atom = if sp.no_underline {
                    0
                } else if sp.ghost {
                    self.ghost
                } else if is_converting {
                    if sp.focused {
                        self.target_converted
                    } else {
                        self.converted
                    }
                } else {
                    self.input
                };
                if atom != 0 {
                    let var = VARIANT::from(atom as i32);
                    let _ = prop.SetValue(ec, &span_range, &var);
                }
                let _ = span_range.Collapse(ec, TF_ANCHOR_END);
            }
        }
    }
}
