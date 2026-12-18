//! Windows Text Services Framework (TSF) COM DLL entrypoints for Kaeru IME (`kaeru_tsf.dll`).

pub mod client_state;

#[cfg(windows)]
mod display_attr;
#[cfg(windows)]
mod keys;
#[cfg(windows)]
mod langbar;
#[cfg(any(windows, test))]
mod menu;
#[cfg(windows)]
mod pipe_client;
#[cfg(windows)]
mod popup;
#[cfg(windows)]
mod registration;
#[cfg(windows)]
mod text_service;

#[cfg(windows)]
mod dll_exports {
    use crate::registration::{register_server, unregister_server, CLSID_KAERU_TSF};
    use crate::text_service::KaeruTextService;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicIsize, AtomicU32, Ordering};
    use windows::core::{implement, GUID, HRESULT, IUnknown, Interface, Result as WinResult};
    use windows::Win32::Foundation::{
        BOOL, CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, E_INVALIDARG, HINSTANCE, HMODULE,
        S_FALSE, S_OK,
    };
    use windows::Win32::System::Com::{IClassFactory, IClassFactory_Impl};
    use windows::Win32::System::SystemServices::DLL_PROCESS_ATTACH;

    static DLL_HMODULE: AtomicIsize = AtomicIsize::new(0);
    static DLL_LOCK_COUNT: AtomicU32 = AtomicU32::new(0);
    static DLL_OBJECT_COUNT: AtomicU32 = AtomicU32::new(0);

    /// RAII guard tracking live COM objects so `DllCanUnloadNow()` NEVER allows `CoFreeUnusedLibraries`
    /// to unload `kaeru_tsf.dll` while any TSF service, langbar item, edit session, or popup is alive.
    pub struct DllObjectGuard;

    impl DllObjectGuard {
        pub fn new() -> Self {
            DLL_OBJECT_COUNT.fetch_add(1, Ordering::SeqCst);
            Self
        }
    }

    impl Default for DllObjectGuard {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Drop for DllObjectGuard {
        fn drop(&mut self) {
            DLL_OBJECT_COUNT.fetch_sub(1, Ordering::SeqCst);
        }
    }

    pub fn dll_hinstance() -> HINSTANCE {
        HINSTANCE(DLL_HMODULE.load(Ordering::Relaxed) as *mut c_void)
    }

    #[implement(IClassFactory)]
    struct KaeruClassFactory;

    impl IClassFactory_Impl for KaeruClassFactory_Impl {
        fn CreateInstance(
            &self,
            punkouter: Option<&IUnknown>,
            riid: *const GUID,
            ppvobject: *mut *mut c_void,
        ) -> WinResult<()> {
            if ppvobject.is_null() || riid.is_null() {
                return Err(E_INVALIDARG.into());
            }
            unsafe {
                *ppvobject = std::ptr::null_mut();
            }
            if punkouter.is_some() {
                return Err(CLASS_E_NOAGGREGATION.into());
            }
            let tip: IUnknown = KaeruTextService::new().into();
            unsafe { tip.query(&*riid, ppvobject).ok() }
        }

        fn LockServer(&self, flock: BOOL) -> WinResult<()> {
            if flock.as_bool() {
                DLL_LOCK_COUNT.fetch_add(1, Ordering::SeqCst);
            } else {
                DLL_LOCK_COUNT.fetch_sub(1, Ordering::SeqCst);
            }
            Ok(())
        }
    }

    #[no_mangle]
    pub extern "system" fn DllMain(hinst: HMODULE, reason: u32, _reserved: *mut c_void) -> BOOL {
        if reason == DLL_PROCESS_ATTACH {
            DLL_HMODULE.store(hinst.0 as isize, Ordering::Relaxed);
        }
        BOOL(1)
    }

    /// COM class factory entrypoint exported by `kaeru_tsf.dll`.
    ///
    /// # Safety
    /// Called by the Windows COM runtime with valid `rclsid`, `riid`, and writable `ppv` pointers.
    #[no_mangle]
    pub unsafe extern "system" fn DllGetClassObject(
        rclsid: *const GUID,
        riid: *const GUID,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        if rclsid.is_null() || riid.is_null() || ppv.is_null() {
            return E_INVALIDARG;
        }
        *ppv = std::ptr::null_mut();
        if *rclsid != CLSID_KAERU_TSF {
            return CLASS_E_CLASSNOTAVAILABLE;
        }
        let factory: IUnknown = KaeruClassFactory.into();
        factory.query(&*riid, ppv)
    }

    #[no_mangle]
    pub extern "system" fn DllCanUnloadNow() -> HRESULT {
        if DLL_LOCK_COUNT.load(Ordering::SeqCst) == 0
            && DLL_OBJECT_COUNT.load(Ordering::SeqCst) == 0
            && crate::menu::workers_idle()
        {
            S_OK
        } else {
            S_FALSE
        }
    }

    #[no_mangle]
    pub extern "system" fn DllRegisterServer() -> HRESULT {
        match register_server() {
            Ok(()) => S_OK,
            Err(e) => e.code(),
        }
    }

    #[no_mangle]
    pub extern "system" fn DllUnregisterServer() -> HRESULT {
        match unregister_server() {
            Ok(()) => S_OK,
            Err(e) => e.code(),
        }
    }
}

#[cfg(windows)]
pub use dll_exports::{
    dll_hinstance, DllCanUnloadNow, DllGetClassObject, DllMain, DllObjectGuard, DllRegisterServer,
    DllUnregisterServer,
};
