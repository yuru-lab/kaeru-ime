//! COM & Windows 11 TSF profile / category registration (`regsvr32 kaeru_tsf.dll` & `/u`).
use std::os::windows::ffi::OsStrExt;
use windows::core::{GUID, PCWSTR};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW, HKEY, HKEY_CLASSES_ROOT,
    KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ,
};
use windows::Win32::UI::TextServices::{
    CLSID_TF_CategoryMgr, CLSID_TF_InputProcessorProfiles, GUID_TFCAT_DISPLAYATTRIBUTEPROVIDER,
    GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT, GUID_TFCAT_TIPCAP_INPUTMODECOMPARTMENT,
    GUID_TFCAT_TIPCAP_SECUREMODE, GUID_TFCAT_TIPCAP_SYSTRAYSUPPORT,
    GUID_TFCAT_TIPCAP_UIELEMENTENABLED, GUID_TFCAT_TIP_KEYBOARD, ITfCategoryMgr,
    ITfInputProcessorProfileMgr,
};

pub const CLSID_KAERU_TSF: GUID = GUID::from_u128(0x7e4a_1b82_9d3c_4f61_b2a5_3c8e_7f10_29a1);
pub const GUID_KAERU_PROFILE: GUID = GUID::from_u128(0x8f5b_2c93_ae4d_4072_c3b6_4d9f_8021_3ab2);
pub const LANGID_JA_JP: u16 = 0x0411;

const CATEGORIES: &[GUID] = &[
    GUID_TFCAT_TIP_KEYBOARD,
    GUID_TFCAT_DISPLAYATTRIBUTEPROVIDER,
    GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT,
    GUID_TFCAT_TIPCAP_SYSTRAYSUPPORT,
    GUID_TFCAT_TIPCAP_SECUREMODE,
];

/// Full superset (including previously registered categories) removed cleanly on unregister.
const UNREGISTER_CATEGORIES: &[GUID] = &[
    GUID_TFCAT_TIP_KEYBOARD,
    GUID_TFCAT_DISPLAYATTRIBUTEPROVIDER,
    GUID_TFCAT_TIPCAP_IMMERSIVESUPPORT,
    GUID_TFCAT_TIPCAP_SYSTRAYSUPPORT,
    GUID_TFCAT_TIPCAP_UIELEMENTENABLED,
    GUID_TFCAT_TIPCAP_SECUREMODE,
    GUID_TFCAT_TIPCAP_INPUTMODECOMPARTMENT,
];

fn to_wide_nul(s: &str) -> Vec<u16> {
    std::ffi::OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn clsid_string() -> String {
    "{7E4A1B82-9D3C-4F61-B2A5-3C8E7F1029A1}".to_string()
}

fn current_dll_path() -> Result<String, windows::core::Error> {
    let mut buf = [0u16; 1024];
    let len = unsafe { GetModuleFileNameW(crate::dll_hinstance(), &mut buf) } as usize;
    if len == 0 {
        return Err(windows::core::Error::from_win32());
    }
    Ok(String::from_utf16_lossy(&buf[..len]))
}

unsafe fn reg_set_sz(root: HKEY, subkey: &str, name: Option<&str>, value: &str) -> Result<(), windows::core::Error> {
    let sub_w = to_wide_nul(subkey);
    let mut hkey = HKEY::default();
    RegCreateKeyExW(
        root,
        PCWSTR(sub_w.as_ptr()),
        0,
        PCWSTR::null(),
        REG_OPTION_NON_VOLATILE,
        KEY_WRITE,
        None,
        &mut hkey,
        None,
    )
    .ok()?;
    let val_w = to_wide_nul(value);
    let val_bytes =
        std::slice::from_raw_parts(val_w.as_ptr() as *const u8, val_w.len() * 2);
    let name_w = name.map(to_wide_nul);
    let name_ptr = name_w
        .as_ref()
        .map_or(PCWSTR::null(), |v| PCWSTR(v.as_ptr()));
    let res = RegSetValueExW(hkey, name_ptr, 0, REG_SZ, Some(val_bytes)).ok();
    let _ = RegCloseKey(hkey);
    res
}

pub fn register_server() -> Result<(), windows::core::Error> {
    let dll_path = current_dll_path()?;
    let clsid_key = format!("CLSID\\{}", clsid_string());
    let inproc_key = format!("{clsid_key}\\InprocServer32");

    unsafe {
        reg_set_sz(HKEY_CLASSES_ROOT, &clsid_key, None, "Kaeru IME")?;
        reg_set_sz(HKEY_CLASSES_ROOT, &inproc_key, None, &dll_path)?;
        reg_set_sz(HKEY_CLASSES_ROOT, &inproc_key, Some("ThreadingModel"), "Apartment")?;

        let init_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let res = (|| -> Result<(), windows::core::Error> {
            let mgr: ITfInputProcessorProfileMgr =
                CoCreateInstance(&CLSID_TF_InputProcessorProfiles, None, CLSCTX_INPROC_SERVER)?;
            let desc: Vec<u16> = "Kaeru IME".encode_utf16().collect();
            let icon: Vec<u16> = dll_path.encode_utf16().collect();
            mgr.RegisterProfile(
                &CLSID_KAERU_TSF,
                LANGID_JA_JP,
                &GUID_KAERU_PROFILE,
                &desc,
                &icon,
                0,
                None,
                0,
                true,
                0,
            )?;

            let cat_mgr: ITfCategoryMgr =
                CoCreateInstance(&CLSID_TF_CategoryMgr, None, CLSCTX_INPROC_SERVER)?;
            // Clean up any legacy categories no longer advertised (e.g. UIELEMENTENABLED)
            for cat in UNREGISTER_CATEGORIES {
                let _ = cat_mgr.UnregisterCategory(&CLSID_KAERU_TSF, cat, &CLSID_KAERU_TSF);
            }
            for cat in CATEGORIES {
                cat_mgr.RegisterCategory(&CLSID_KAERU_TSF, cat, &CLSID_KAERU_TSF)?;
            }
            Ok(())
        })();
        if init_hr.is_ok() {
            CoUninitialize();
        }
        res
    }
}

pub fn unregister_server() -> Result<(), windows::core::Error> {
    unsafe {
        let init_hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        if let Ok(cat_mgr) = CoCreateInstance::<_, ITfCategoryMgr>(
            &CLSID_TF_CategoryMgr,
            None,
            CLSCTX_INPROC_SERVER,
        ) {
            for cat in UNREGISTER_CATEGORIES {
                let _ = cat_mgr.UnregisterCategory(&CLSID_KAERU_TSF, cat, &CLSID_KAERU_TSF);
            }
        }
        if let Ok(mgr) = CoCreateInstance::<_, ITfInputProcessorProfileMgr>(
            &CLSID_TF_InputProcessorProfiles,
            None,
            CLSCTX_INPROC_SERVER,
        ) {
            let _ = mgr.UnregisterProfile(&CLSID_KAERU_TSF, LANGID_JA_JP, &GUID_KAERU_PROFILE, 0);
        }
        if init_hr.is_ok() {
            CoUninitialize();
        }

        let clsid_key = to_wide_nul(&format!("CLSID\\{}", clsid_string()));
        let _ = RegDeleteTreeW(HKEY_CLASSES_ROOT, PCWSTR(clsid_key.as_ptr()));
        Ok(())
    }
}
