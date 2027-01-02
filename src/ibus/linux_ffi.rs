//! Linux IBus C-FFI adapter (dynamically loads `libibus-1.0` and `libglib-2.0`).
use super::controller::IbusBridge;
#[cfg(unix)]
use super::protocol::*;
#[cfg(unix)]
use super::stdio::detect_system_xkb_layout;
use crate::diag_log::{log, Cause, LogEvent, Outcome, Step};
#[cfg(unix)]
use std::collections::HashMap;
#[cfg(unix)]
use std::ffi::{c_char, c_int, c_uint, c_ulong, c_void, CStr, CString};
#[cfg(unix)]
use std::sync::{Mutex, OnceLock};

#[cfg(unix)]
mod native_ibus {
    use super::*;
    use super::super::controller::PrivacyMode;
    use crate::diag_log::Op;
    use crate::ibus::bridge_failure;

    extern "C" {
        fn dlopen(filename: *const c_char, flags: c_int) -> *mut c_void;
        fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    }

    const RTLD_LAZY: c_int = 1;
    const RTLD_GLOBAL: c_int = 0x100;

    struct IbusFfi {
        ibus_init: unsafe extern "C" fn(),
        ibus_main: unsafe extern "C" fn(),
        #[cfg(target_os = "linux")]
        ibus_quit: unsafe extern "C" fn(),
        #[cfg(target_os = "linux")]
        flush: unsafe extern "C" fn(*mut c_void, *mut c_void, *mut *mut c_void) -> c_int,
        #[cfg(target_os = "linux")]
        global_engine: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
        #[cfg(target_os = "linux")]
        engine_name: unsafe extern "C" fn(*mut c_void) -> *const c_char,
        #[cfg(target_os = "linux")]
        unref: unsafe extern "C" fn(*mut c_void),
        #[cfg(target_os = "linux")]
        select_engine: unsafe extern "C" fn(
            *mut c_void, *const c_char, c_int, *mut c_void,
            Option<unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void)>, *mut c_void,
        ),
        ibus_bus_new: unsafe extern "C" fn() -> *mut c_void,
        ibus_bus_is_connected: unsafe extern "C" fn(*mut c_void) -> c_int,
        ibus_bus_get_connection: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
        ibus_bus_register_component: unsafe extern "C" fn(*mut c_void, *mut c_void) -> c_int,
        ibus_bus_request_name: unsafe extern "C" fn(*mut c_void, *const c_char, u32) -> u32,
        ibus_component_new: unsafe extern "C" fn(
            *const c_char,
            *const c_char,
            *const c_char,
            *const c_char,
            *const c_char,
            *const c_char,
            *const c_char,
            *const c_char,
        ) -> *mut c_void,
        ibus_engine_desc_new: unsafe extern "C" fn(
            *const c_char,
            *const c_char,
            *const c_char,
            *const c_char,
            *const c_char,
            *const c_char,
            *const c_char,
            *const c_char,
        ) -> *mut c_void,
        ibus_component_add_engine: unsafe extern "C" fn(*mut c_void, *mut c_void),
        ibus_factory_new: unsafe extern "C" fn(*mut c_void) -> *mut c_void,
        ibus_engine_get_type: unsafe extern "C" fn() -> usize,
        g_object_new: unsafe extern "C" fn(usize, *const c_char, ...) -> *mut c_void,
        ibus_text_new_from_string: unsafe extern "C" fn(*const c_char) -> *mut c_void,
        ibus_text_get_text: unsafe extern "C" fn(*mut c_void) -> *const c_char,
        ibus_attr_list_new: unsafe extern "C" fn() -> *mut c_void,
        ibus_attr_underline_new: unsafe extern "C" fn(c_uint, c_uint, c_uint) -> *mut c_void,
        ibus_attr_foreground_new: unsafe extern "C" fn(c_uint, c_uint, c_uint) -> *mut c_void,
        ibus_attr_list_append: unsafe extern "C" fn(*mut c_void, *mut c_void),
        ibus_text_set_attributes: unsafe extern "C" fn(*mut c_void, *mut c_void),
        ibus_engine_update_preedit_text_with_mode:
            unsafe extern "C" fn(*mut c_void, *mut c_void, c_uint, c_int, c_uint),
        ibus_engine_hide_preedit_text: unsafe extern "C" fn(*mut c_void),
        ibus_engine_commit_text: unsafe extern "C" fn(*mut c_void, *mut c_void),
        ibus_engine_get_content_type: unsafe extern "C" fn(*mut c_void, *mut c_uint, *mut c_uint),
        ibus_engine_get_surrounding_text:
            unsafe extern "C" fn(*mut c_void, *mut *mut c_void, *mut c_uint, *mut c_uint),
        ibus_engine_delete_surrounding_text: unsafe extern "C" fn(*mut c_void, c_int, c_uint),
        ibus_lookup_table_new: unsafe extern "C" fn(c_uint, c_uint, c_int, c_int) -> *mut c_void,
        ibus_lookup_table_set_orientation: unsafe extern "C" fn(*mut c_void, c_int),
        ibus_lookup_table_append_label: unsafe extern "C" fn(*mut c_void, *mut c_void),
        ibus_lookup_table_append_candidate: unsafe extern "C" fn(*mut c_void, *mut c_void),
        ibus_engine_update_lookup_table: unsafe extern "C" fn(*mut c_void, *mut c_void, c_int),
        ibus_engine_hide_lookup_table: unsafe extern "C" fn(*mut c_void),
        ibus_engine_update_auxiliary_text: unsafe extern "C" fn(*mut c_void, *mut c_void, c_int),
        ibus_engine_hide_auxiliary_text: unsafe extern "C" fn(*mut c_void),
        ibus_prop_list_new: unsafe extern "C" fn() -> *mut c_void,
        ibus_prop_list_append: unsafe extern "C" fn(*mut c_void, *mut c_void),
        ibus_property_new: unsafe extern "C" fn(
            *const c_char,
            c_uint,
            *mut c_void,
            *const c_char,
            *mut c_void,
            c_int,
            c_int,
            c_uint,
            *mut c_void,
        ) -> *mut c_void,
        ibus_property_set_symbol: unsafe extern "C" fn(*mut c_void, *mut c_void),
        ibus_engine_register_properties: unsafe extern "C" fn(*mut c_void, *mut c_void),
        ibus_engine_update_property: unsafe extern "C" fn(*mut c_void, *mut c_void),
        g_signal_connect_data: unsafe extern "C" fn(
            *mut c_void,
            *const c_char,
            *mut c_void,
            *mut c_void,
            *mut c_void,
            c_int,
        ) -> c_ulong,
        g_signal_stop_emission_by_name: unsafe extern "C" fn(*mut c_void, *const c_char),
        g_timeout_add: unsafe extern "C" fn(c_uint, *mut c_void, *mut c_void) -> c_uint,
        g_main_current_source: unsafe extern "C" fn() -> *mut c_void,
        g_source_get_id: unsafe extern "C" fn(*mut c_void) -> c_uint,
        g_source_remove: unsafe extern "C" fn(c_uint) -> c_int,
    }

    unsafe impl Send for IbusFfi {}
    unsafe impl Sync for IbusFfi {}

    unsafe fn load_sym<T>(handle: *mut c_void, name: &str) -> Result<T, Cause> {
        let c_name = CString::new(name).unwrap();
        let ptr = dlsym(handle, c_name.as_ptr());
        if ptr.is_null() {
            return Err(Cause::IncompatibleLibrary);
        }
        Ok(std::mem::transmute_copy(&ptr))
    }

    unsafe fn load_ibus_ffi() -> Result<IbusFfi, Cause> {
        let ibus = dlopen(c"libibus-1.0.so.5".as_ptr(), RTLD_LAZY | RTLD_GLOBAL);
        if ibus.is_null() {
            return Err(Cause::LibraryRefused);
        }
        let gobj = dlopen(c"libgobject-2.0.so.0".as_ptr(), RTLD_LAZY | RTLD_GLOBAL);
        if gobj.is_null() {
            return Err(Cause::LibraryRefused);
        }
        let glib = dlopen(c"libglib-2.0.so.0".as_ptr(), RTLD_LAZY | RTLD_GLOBAL);
        if glib.is_null() {
            return Err(Cause::LibraryRefused);
        }
        Ok(IbusFfi {
            ibus_init: load_sym(ibus, "ibus_init")?,
            ibus_main: load_sym(ibus, "ibus_main")?,
            #[cfg(target_os = "linux")]
            ibus_quit: load_sym(ibus, "ibus_quit")?,
            #[cfg(target_os = "linux")]
            flush: load_sym(ibus, "g_dbus_connection_flush_sync")?,
            #[cfg(target_os = "linux")]
            global_engine: load_sym(ibus, "ibus_bus_get_global_engine")?,
            #[cfg(target_os = "linux")]
            engine_name: load_sym(ibus, "ibus_engine_desc_get_name")?,
            #[cfg(target_os = "linux")]
            unref: load_sym(gobj, "g_object_unref")?,
            #[cfg(target_os = "linux")]
            select_engine: load_sym(ibus, "ibus_bus_set_global_engine_async")?,
            ibus_bus_new: load_sym(ibus, "ibus_bus_new")?,
            ibus_bus_is_connected: load_sym(ibus, "ibus_bus_is_connected")?,
            ibus_bus_get_connection: load_sym(ibus, "ibus_bus_get_connection")?,
            ibus_bus_register_component: load_sym(ibus, "ibus_bus_register_component")?,
            ibus_bus_request_name: load_sym(ibus, "ibus_bus_request_name")?,
            ibus_component_new: load_sym(ibus, "ibus_component_new")?,
            ibus_engine_desc_new: load_sym(ibus, "ibus_engine_desc_new")?,
            ibus_component_add_engine: load_sym(ibus, "ibus_component_add_engine")?,
            ibus_factory_new: load_sym(ibus, "ibus_factory_new")?,
            ibus_engine_get_type: load_sym(ibus, "ibus_engine_get_type")?,
            g_object_new: load_sym(gobj, "g_object_new")?,
            ibus_text_new_from_string: load_sym(ibus, "ibus_text_new_from_string")?,
            ibus_text_get_text: load_sym(ibus, "ibus_text_get_text")?,
            ibus_attr_list_new: load_sym(ibus, "ibus_attr_list_new")?,
            ibus_attr_underline_new: load_sym(ibus, "ibus_attr_underline_new")?,
            ibus_attr_foreground_new: load_sym(ibus, "ibus_attr_foreground_new")?,
            ibus_attr_list_append: load_sym(ibus, "ibus_attr_list_append")?,
            ibus_text_set_attributes: load_sym(ibus, "ibus_text_set_attributes")?,
            ibus_engine_update_preedit_text_with_mode: load_sym(
                ibus,
                "ibus_engine_update_preedit_text_with_mode",
            )?,
            ibus_engine_hide_preedit_text: load_sym(ibus, "ibus_engine_hide_preedit_text")?,
            ibus_engine_commit_text: load_sym(ibus, "ibus_engine_commit_text")?,
            ibus_engine_get_content_type: load_sym(ibus, "ibus_engine_get_content_type")?,
            ibus_engine_get_surrounding_text: load_sym(ibus, "ibus_engine_get_surrounding_text")?,
            ibus_engine_delete_surrounding_text: load_sym(
                ibus,
                "ibus_engine_delete_surrounding_text",
            )?,
            ibus_lookup_table_new: load_sym(ibus, "ibus_lookup_table_new")?,
            ibus_lookup_table_set_orientation: load_sym(
                ibus,
                "ibus_lookup_table_set_orientation",
            )?,
            ibus_lookup_table_append_label: load_sym(ibus, "ibus_lookup_table_append_label")?,
            ibus_lookup_table_append_candidate: load_sym(
                ibus,
                "ibus_lookup_table_append_candidate",
            )?,
            ibus_engine_update_lookup_table: load_sym(ibus, "ibus_engine_update_lookup_table")?,
            ibus_engine_hide_lookup_table: load_sym(ibus, "ibus_engine_hide_lookup_table")?,
            ibus_engine_update_auxiliary_text: load_sym(ibus, "ibus_engine_update_auxiliary_text")?,
            ibus_engine_hide_auxiliary_text: load_sym(ibus, "ibus_engine_hide_auxiliary_text")?,
            ibus_prop_list_new: load_sym(ibus, "ibus_prop_list_new")?,
            ibus_prop_list_append: load_sym(ibus, "ibus_prop_list_append")?,
            ibus_property_new: load_sym(ibus, "ibus_property_new")?,
            ibus_property_set_symbol: load_sym(ibus, "ibus_property_set_symbol")?,
            ibus_engine_register_properties: load_sym(ibus, "ibus_engine_register_properties")?,
            ibus_engine_update_property: load_sym(ibus, "ibus_engine_update_property")?,
            g_signal_connect_data: load_sym(gobj, "g_signal_connect_data")?,
            g_signal_stop_emission_by_name: load_sym(gobj, "g_signal_stop_emission_by_name")?,
            g_timeout_add: load_sym(glib, "g_timeout_add")?,
            g_main_current_source: load_sym(glib, "g_main_current_source")?,
            g_source_get_id: load_sym(glib, "g_source_get_id")?,
            g_source_remove: load_sym(glib, "g_source_remove")?,
        })
    }

    type ContentType = (u32, u32);

    enum ScopeEvent {
        Report,
        Key,
    }

    struct Focus {
        engine: usize,
        client: String,
        reported: Option<ContentType>,
        recheck: Option<ContentType>,
    }

    #[derive(Default)]
    struct Protection {
        floor: PrivacyMode,
        at_blur: Option<(usize, String, ContentType)>,
    }

    // The field owns restrictions. A focus owns only its evidence for a return.
    #[derive(Default)]
    struct FocusOwner {
        fields: HashMap<usize, u64>,
        active: Option<Focus>,
        protected: HashMap<u64, Protection>,
        pending: HashMap<u64, std::sync::Weak<std::sync::atomic::AtomicBool>>,
    }

    impl FocusOwner {
        fn field(path: &str) -> Option<u64> {
            let id = path.strip_prefix("/org/freedesktop/IBus/InputContext_")?;
            if id.starts_with(['+', '0']) { return None; }
            id.parse().ok()
        }

        fn focus(&mut self, engine: usize, path: &str, client: &str) -> bool {
            self.active = None;
            let Some(field) = Self::field(path) else { return false };
            if client.is_empty() || client == "dummy" || client.starts_with("fake") {
                return false;
            }
            let recheck = self.protected.get_mut(&field)
                .and_then(|guard| guard.at_blur.take())
                .filter(|(e, c, _)| *e == engine && c == client)
                .map(|(_, _, attrs)| attrs);
            self.active = Some(Focus { engine, client: client.to_owned(), reported: None, recheck });
            self.fields.insert(engine, field) != Some(field)
        }

        fn bind(&mut self, bridge: &mut IbusBridge, engine: usize, path: &str, client: &str) {
            if let Some(active) = bridge.active_context.clone() {
                bridge.focus_out(&active);
            }
            let previous = self.fields.get(&engine).copied();
            if !self.focus(engine, path, client) {
                return;
            }
            let slot = context_id_for_engine(engine as *mut c_void);
            if let Some(field) = previous {
                self.detach(bridge, &slot, field);
            }
            let field = self.fields[&engine];
            // Retire the old slot before transferring its outstanding learning token.
            if let Some((&old, _)) = self.fields.iter().find(|&(e, f)| *e != engine && *f == field) {
                self.fields.remove(&old);
                self.detach(bridge, &context_id_for_engine(old as *mut c_void), field);
            }
            let ctx = bridge.contexts.entry(slot).or_default();
            ctx.block_host_text = self.protected.contains_key(&field);
            if let Some(token) = self.pending.remove(&field).and_then(|r| r.upgrade()) {
                ctx.learning_revoked = token;
            }
        }

        fn detach(&mut self, bridge: &mut IbusBridge, slot: &str, field: u64) {
            let Some(ctx) = bridge.contexts.remove(slot) else { return };
            if ctx.block_host_text {
                // Manual protection leaves a host-text ban, not an OS mode override.
                self.protected.entry(field).or_default();
            }
            // A returning field may revoke a confirmed but unpublished word.
            // No input text or strong reference survives here.
            self.pending.retain(|_, r| r.strong_count() != 0);
            if std::sync::Arc::strong_count(&ctx.learning_revoked) > 1 {
                self.pending.insert(field, std::sync::Arc::downgrade(&ctx.learning_revoked));
            }
        }

        fn client(&self, engine: usize) -> Option<&str> {
            self.active.as_ref().filter(|f| f.engine == engine).map(|f| f.client.as_str())
        }

        fn close(&mut self, engine: usize, path: Option<&str>) -> bool {
            if self.client(engine).is_none()
                || path.is_some_and(|p| Self::field(p).as_ref() != self.fields.get(&engine))
            {
                return false;
            }
            let focus = self.active.take().unwrap();
            if let (Some(_), Some(attrs)) = (path, focus.reported.or(focus.recheck)) {
                if let Some(guard) = self.protected.get_mut(&self.fields[&engine]) {
                    guard.at_blur = Some((engine, focus.client, attrs));
                }
            }
            true
        }

        fn scope(&mut self, engine: usize, event: ScopeEvent, purpose: u32, hints: u32) -> Option<PrivacyMode> {
            let field = *self.fields.get(&engine)?;
            let active = self.active.as_mut().filter(|f| f.engine == engine);
            let scope = PrivacyMode::from_content(purpose, hints);
            let attrs = (purpose, hints);
            if active.is_none() && (matches!(event, ScopeEvent::Key) || scope == PrivacyMode::Normal) {
                return None;
            }
            if scope != PrivacyMode::Normal {
                // A late restriction may still revoke an outstanding save after blur.
                let guard = self.protected.entry(field).or_default();
                guard.floor = guard.floor.max(scope);
                guard.at_blur = None;
            }
            // FREE_FORM without hints and an omitted declaration have identical values.
            let default = if attrs == (0, 0) { PrivacyMode::Private } else { scope };
            let Some(guard) = self.protected.get_mut(&field) else { return Some(default) };
            if let Some(focus) = active {
                if focus.recheck != Some(attrs) {
                    focus.recheck = None;
                }
                match event {
                    ScopeEvent::Report => {
                        focus.reported = (guard.floor == PrivacyMode::Sensitive
                            && scope != PrivacyMode::Sensitive && attrs != (0, 0)).then_some(attrs);
                    }
                    ScopeEvent::Key => {
                        // A cache sample can confirm a report across blur, never originate one.
                        if focus.recheck.take().is_some() {
                            guard.floor = PrivacyMode::Private;
                        }
                        focus.reported = focus.reported.filter(|a| *a == attrs);
                    }
                }
            }
            Some(guard.floor.max(default))
        }
    }

    struct NativeDaemonState {
        ffi: IbusFfi,
        #[cfg(target_os = "linux")]
        bus: usize,
        connection: usize,
        engine_seq: u64,
        #[cfg(target_os = "linux")]
        install: Option<std::path::PathBuf>,
        #[cfg(target_os = "linux")]
        retiring: bool,
        owner: FocusOwner,
        bridge: IbusBridge,
        pending_timers: HashMap<usize, (c_uint, Option<u64>)>,
        displayed_lookups: HashMap<usize, Option<u64>>,
        pending_ghosts: HashMap<usize, (c_uint, IbusAction)>,
    }

    static NATIVE_STATE: OnceLock<Mutex<NativeDaemonState>> = OnceLock::new();

    #[cfg(target_os = "linux")]
    fn deb_root() -> &'static std::path::Path {
        std::path::Path::new("/usr/lib/kaeru-ime")
    }

    #[cfg(target_os = "linux")]
    impl NativeDaemonState {
        fn kaeru_selected(&self) -> Option<bool> {
            // SAFETY: the bus stays live until exec. The descriptor owns its name.
            unsafe {
                let engine = (self.ffi.global_engine)(self.bus as *mut c_void);
                if engine.is_null() {
                    return None;
                }
                let name = (self.ffi.engine_name)(engine);
                let selected = !name.is_null() && CStr::from_ptr(name) == c"kaeru-ime";
                (self.ffi.unref)(engine);
                Some(selected)
            }
        }

        fn pending(&self) -> bool {
            self.install
                .as_ref()
                .is_some_and(|root| {
                    if root == deb_root() {
                        crate::admission::deb::pending()
                    } else {
                        crate::admission::pending(root).unwrap_or(false)
                    }
                })
        }
    }

    #[cfg(target_os = "linux")]
    unsafe extern "C" fn on_update_timeout(_: *mut c_void) -> c_int {
        let Some(mut st) = NATIVE_STATE.get().and_then(|lock| lock.lock().ok()) else {
            return 0;
        };
        if !st.pending() || !st.bridge.ready_for_update() {
            return 1;
        }
        // Flush queued D-Bus commits before closing this engine's connection on exec.
        if (st.ffi.flush)(
            st.connection as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        ) == 0
        {
            return 1;
        }
        st.retiring = true;
        (st.ffi.ibus_quit)();
        0
    }

    #[cfg(target_os = "linux")]
    pub(super) fn retired_install() -> Result<Option<(std::path::PathBuf, bool)>, Cause> {
        let mut st = NATIVE_STATE
            .get()
            .ok_or(Cause::IbusUnavailable)?
            .lock()
            .map_err(|_| Cause::IbusUnavailable)?;
        if let Some(root) = st.install.take() {
            if root != deb_root() {
                match std::fs::remove_file(root.join(".update/ibus-ready")) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(Cause::from_io(&e)),
                }
            }
            if st.retiring {
                return Ok(Some((root, st.kaeru_selected() == Some(true))));
            }
        }
        Ok(None)
    }

    fn context_id_for_engine(engine: *mut c_void) -> String {
        format!("engine-{:x}", engine as usize)
    }

    // IBus owns the text. Consume it before making another call into the engine.
    unsafe fn with_surrounding_text<T>(
        ffi: &IbusFfi,
        engine: *mut c_void,
        read: impl FnOnce(&str, c_uint, c_uint) -> T,
    ) -> Option<T> {
        let mut text = std::ptr::null_mut();
        let (mut cursor, mut anchor) = (0, 0);
        (ffi.ibus_engine_get_surrounding_text)(engine, &mut text, &mut cursor, &mut anchor);
        if text.is_null() {
            return None;
        }
        let ptr = (ffi.ibus_text_get_text)(text);
        if ptr.is_null() {
            return None;
        }
        Some(read(CStr::from_ptr(ptr).to_str().ok()?, cursor, anchor))
    }

    fn deletion_matches(
        text: &str,
        cursor: c_uint,
        anchor: c_uint,
        count: usize,
        expected: Option<&str>,
    ) -> bool {
        let Some(start) = (cursor as usize).checked_sub(count) else {
            return false;
        };
        cursor == anchor
            && count > 0
            && expected.is_some_and(|s| {
                s.chars().count() == count && text.chars().skip(start).take(count).eq(s.chars())
            })
    }

    const IBUS_ATTR_UNDERLINE_SINGLE: c_uint = 1;
    const IBUS_ATTR_UNDERLINE_DOUBLE: c_uint = 2;
    const IBUS_ORIENTATION_VERTICAL: c_int = 1;

    /// Pure underline-only attribute mapping for Linux IBus preedit spans:
    /// - Ghost / `no_underline` spans receive no underline.
    /// - Single-clause preedit (composing or single-segment converting) and unfocused clauses
    ///   receive a clean single underline (`IBUS_ATTR_UNDERLINE_SINGLE`).
    /// - Only the focused clause in multi-segment conversion receives `IBUS_ATTR_UNDERLINE_DOUBLE`
    ///   so active-clause distinction stays pure underline-only with zero background/text color.
    fn preedit_underline_kind(span: &PreeditSpan, has_multiple_clauses: bool) -> Option<c_uint> {
        if span.ghost || span.no_underline {
            None
        } else if span.focused && has_multiple_clauses {
            Some(IBUS_ATTR_UNDERLINE_DOUBLE)
        } else {
            Some(IBUS_ATTR_UNDERLINE_SINGLE)
        }
    }

    fn has_multiple_underlined_clauses(spans: &[PreeditSpan]) -> bool {
        spans
            .iter()
            .filter(|s| !s.ghost && !s.no_underline && !s.text.is_empty())
            .count()
            > 1
    }

    struct NativePreedit<'a> {
        text: &'a str,
        spans: &'a [PreeditSpan],
        mode: c_uint,
        pill: Option<&'a str>,
    }

    fn native_preedit(view: &PreeditView, allow_blur_commit: bool) -> NativePreedit<'_> {
        // IBus commits (1) or clears (0) the entire preedit on blur. Show a mixed
        // completion separately so the host can commit only the typed prefix.
        let mut text = view.text.as_str();
        let mut spans = view.spans.as_slice();
        let mut pill = view.ghost_display.as_deref();
        if let Some((last, typed)) = spans.split_last() {
            if last.ghost && !typed.is_empty() {
                if let Some(prefix) = text.strip_suffix(&last.text) {
                    pill = Some(text);
                    text = prefix;
                    spans = typed;
                }
            }
        }
        NativePreedit {
            text,
            spans,
            mode: c_uint::from(allow_blur_commit && !spans.iter().any(|s| s.ghost)),
            pill,
        }
    }

    /// Formats the Linux IBus auxiliary text bar showing active category tabs (`[標準]  単漢字  記号`)
    /// when multiple tabs are present, or `None` when only a single tab exists.
    fn format_ibus_tab_aux(tabs: &[String], active_tab: usize) -> Option<String> {
        if tabs.len() <= 1 {
            return None;
        }
        let active = active_tab.min(tabs.len() - 1);
        let parts: Vec<String> = tabs
            .iter()
            .enumerate()
            .map(|(i, label)| {
                if i == active {
                    format!("[{label}]")
                } else {
                    label.clone()
                }
            })
            .collect();
        Some(parts.join("  "))
    }

    unsafe fn apply_action_to_engine(
        st: &mut NativeDaemonState,
        engine: *mut c_void,
        action: &IbusAction,
    ) {
        let id = &action.context_id;
        if !st.bridge.current_target(id) {
            cancel_poll(st, engine);
            st.displayed_lookups.remove(&(engine as usize));
            (st.ffi.ibus_engine_hide_auxiliary_text)(engine);
            (st.ffi.ibus_engine_hide_lookup_table)(engine);
            (st.ffi.ibus_engine_hide_preedit_text)(engine);
            return;
        }
        let ffi = &st.ffi;
        let commit = action
            .commit_text
            .as_deref()
            .and_then(|s| CString::new(s).ok());
        let count = action.delete_surrounding_chars;
        if count > 0 {
            let expected = action.delete_expected_text.as_deref();
            if !st.bridge.allows_host_text(id)
                || count > c_int::MAX as usize
                || commit.as_ref().is_none_or(|s| s.as_bytes().is_empty())
                || !with_surrounding_text(ffi, engine, |text, cursor, anchor| {
                    deletion_matches(text, cursor, anchor, count, expected)
                })
                .unwrap_or(false)
            {
                st.bridge.reset(id);
                return;
            }
        }
        let preedit = native_preedit(&action.preedit, st.bridge.allows_host_text(id));
        st.displayed_lookups.remove(&(engine as usize));
        // Hide stale preedit & lookup BEFORE committing when returning to Idle (canonical ibus-mozc order
        // for GTK4 / Wayland / Chromium / Electron compatibility).
        let hide_preedit_first = action.commit_text.is_some()
            && (!action.preedit.visible || action.preedit.text.is_empty());
        if hide_preedit_first {
            (ffi.ibus_engine_hide_auxiliary_text)(engine);
            (ffi.ibus_engine_hide_lookup_table)(engine);
            (ffi.ibus_engine_hide_preedit_text)(engine);
        }
        if let Some(commit) = commit {
            let txt = (ffi.ibus_text_new_from_string)(commit.as_ptr());
            if txt.is_null() {
                st.bridge.reset(id);
                return;
            }
            if count > 0 {
                (ffi.ibus_engine_delete_surrounding_text)(
                    engine,
                    -(count as c_int),
                    count as c_uint,
                );
            }
            (ffi.ibus_engine_commit_text)(engine, txt);
            if let Some(commit) = action.commit_id {
                st.bridge.applied(id, commit, true, false);
            }
        }
        if action.preedit.visible && !preedit.text.is_empty() {
            if let Ok(c_str) = CString::new(preedit.text) {
                let txt = (ffi.ibus_text_new_from_string)(c_str.as_ptr());
                let attrs = (ffi.ibus_attr_list_new)();
                if preedit.spans.is_empty() {
                    let total_chars = preedit.text.chars().count() as c_uint;
                    let base_ul =
                        (ffi.ibus_attr_underline_new)(IBUS_ATTR_UNDERLINE_SINGLE, 0, total_chars);
                    (ffi.ibus_attr_list_append)(attrs, base_ul);
                } else {
                    let multi_clause = has_multiple_underlined_clauses(preedit.spans);
                    let mut offset = 0u32;
                    for span in preedit.spans {
                        let len = span.text.chars().count() as u32;
                        if len > 0 {
                            if span.ghost {
                                let fg = (ffi.ibus_attr_foreground_new)(
                                    0x00888888,
                                    offset,
                                    offset + len,
                                );
                                (ffi.ibus_attr_list_append)(attrs, fg);
                            } else if let Some(ul_kind) = preedit_underline_kind(span, multi_clause)
                            {
                                let ul =
                                    (ffi.ibus_attr_underline_new)(ul_kind, offset, offset + len);
                                (ffi.ibus_attr_list_append)(attrs, ul);
                            }
                        }
                        offset += len;
                    }
                }
                (ffi.ibus_text_set_attributes)(txt, attrs);
                (ffi.ibus_engine_update_preedit_text_with_mode)(
                    engine,
                    txt,
                    action.preedit.cursor_chars,
                    1,
                    preedit.mode,
                );
            }
        } else if !hide_preedit_first {
            (ffi.ibus_engine_hide_preedit_text)(engine);
        }

        let pill = preedit
            .pill
            .filter(|s| !s.is_empty() && action.preedit.visible && !action.lookup.visible);
        if action.lookup.visible && !action.lookup.candidates.is_empty() {
            let page_size = if action.lookup.compact_chip {
                1
            } else {
                action.lookup.page_size.max(1)
            };
            let tbl = (ffi.ibus_lookup_table_new)(
                page_size,
                action.lookup.cursor_pos,
                c_int::from(action.lookup.cursor_visible),
                1,
            );
            (ffi.ibus_lookup_table_set_orientation)(tbl, IBUS_ORIENTATION_VERTICAL);
            if action.lookup.compact_chip {
                let lbl = (ffi.ibus_text_new_from_string)(c"⇥".as_ptr());
                (ffi.ibus_lookup_table_append_label)(tbl, lbl);
            } else {
                for n in 1..=page_size {
                    if let Ok(c_lbl) = CString::new(n.to_string()) {
                        let lbl = (ffi.ibus_text_new_from_string)(c_lbl.as_ptr());
                        (ffi.ibus_lookup_table_append_label)(tbl, lbl);
                    }
                }
            }
            for (i, cand) in action.lookup.candidates.iter().enumerate() {
                let display = if action.lookup.compact_chip {
                    match action.lookup.annotations.get(i).map(String::as_str) {
                        Some(ann) if !ann.is_empty() && ann != "Tab" => format!("{cand}  [{ann}]"),
                        _ => cand.clone(),
                    }
                } else {
                    cand.clone()
                };
                if let Ok(c_str) = CString::new(display.as_str()) {
                    let txt = (ffi.ibus_text_new_from_string)(c_str.as_ptr());
                    (ffi.ibus_lookup_table_append_candidate)(tbl, txt);
                }
            }
            (ffi.ibus_engine_update_lookup_table)(engine, tbl, 1);
            if let Some(aux) =
                format_ibus_tab_aux(&action.lookup.tabs, action.lookup.active_tab)
            {
                if let Ok(c_aux) = CString::new(aux.as_str()) {
                    let aux_txt = (ffi.ibus_text_new_from_string)(c_aux.as_ptr());
                    (ffi.ibus_engine_update_auxiliary_text)(engine, aux_txt, 1);
                }
            } else {
                (ffi.ibus_engine_hide_auxiliary_text)(engine);
            }
            st.displayed_lookups
                .insert(engine as usize, action.lookup.candidate_id);
        } else if let Some(pill) = pill {
            (ffi.ibus_engine_hide_auxiliary_text)(engine);
            let tbl = (ffi.ibus_lookup_table_new)(1, 0, 0, 1);
            (ffi.ibus_lookup_table_set_orientation)(tbl, IBUS_ORIENTATION_VERTICAL);
            let lbl = (ffi.ibus_text_new_from_string)(c"⇥".as_ptr());
            (ffi.ibus_lookup_table_append_label)(tbl, lbl);
            if let Ok(c_str) = CString::new(pill) {
                let txt = (ffi.ibus_text_new_from_string)(c_str.as_ptr());
                (ffi.ibus_lookup_table_append_candidate)(tbl, txt);
            }
            (ffi.ibus_engine_update_lookup_table)(engine, tbl, 1);
            st.displayed_lookups.insert(engine as usize, None);
        } else if !hide_preedit_first {
            (ffi.ibus_engine_hide_auxiliary_text)(engine);
            (ffi.ibus_engine_hide_lookup_table)(engine);
        }

        update_poll_timer(st, engine, action);
    }

    unsafe fn cancel_poll(st: &mut NativeDaemonState, engine: *mut c_void) {
        if let Some((source, _)) = st.pending_timers.remove(&(engine as usize)) {
            (st.ffi.g_source_remove)(source);
        }
    }

    unsafe fn update_poll_timer(
        st: &mut NativeDaemonState,
        engine: *mut c_void,
        action: &IbusAction,
    ) {
        if let Some(id) = action.poll_id {
            if matches!(st.pending_timers.get(&(engine as usize)), Some((_, Some(old))) if *old == id)
            {
                return; // Keep the original deadline on pass-through keys.
            }
        }
        cancel_poll(st, engine);
        let Some(ms) = action.poll_after_ms else {
            return;
        };
        let source = (st.ffi.g_timeout_add)(ms, on_poll_timeout as *mut c_void, engine);
        if source != 0 {
            st.pending_timers
                .insert(engine as usize, (source, action.poll_id));
        } else if let Some(id) = action.poll_id {
            if let Ok(reply) = st
                .bridge
                .timer_failed(&context_id_for_engine(engine), id)
                .map_err(bridge_failure(Op::Poll))
            {
                if reply.handled || reply.dismiss_ui {
                    apply_action_to_engine(st, engine, &reply);
                }
            }
        }
    }

    fn take_poll(
        timers: &mut HashMap<usize, (c_uint, Option<u64>)>,
        engine: usize,
        source: c_uint,
    ) -> Option<Option<u64>> {
        let std::collections::hash_map::Entry::Occupied(entry) = timers.entry(engine) else {
            return None;
        };
        (entry.get().0 == source).then(|| entry.remove().1)
    }

    #[test]
    fn stale_glib_source_cannot_consume_replacement_timer() {
        let mut timers = HashMap::from([(1, (12, Some(42))), (2, (13, None))]);
        assert_eq!(take_poll(&mut timers, 1, 11), None);
        assert_eq!(take_poll(&mut timers, 1, 12), Some(Some(42)));
        assert_eq!(take_poll(&mut timers, 1, 12), None);
        assert_eq!(take_poll(&mut timers, 2, 13), Some(None));
    }

    unsafe extern "C" fn on_poll_timeout(engine: *mut c_void) -> c_int {
        if let Some(lock) = NATIVE_STATE.get() {
            if let Ok(mut st) = lock.lock() {
                let source = (st.ffi.g_source_get_id)((st.ffi.g_main_current_source)());
                let Some(id) = take_poll(&mut st.pending_timers, engine as usize, source) else {
                    return 0;
                };
                if let Ok(action) = st
                    .bridge
                    .poll(&context_id_for_engine(engine), id)
                    .map_err(bridge_failure(Op::Poll))
                {
                    if action.handled || action.dismiss_ui {
                        apply_action_to_engine(&mut st, engine, &action);
                    } else if action.poll_after_ms.is_some() {
                        update_poll_timer(&mut st, engine, &action);
                    }
                }
            }
        }
        0 // G_SOURCE_REMOVE
    }

    unsafe extern "C" fn on_deferred_ghost_timeout(user_data: *mut c_void) -> c_int {
        let engine = user_data;
        if let Some(lock) = NATIVE_STATE.get() {
            if let Ok(mut st) = lock.lock() {
                if let Some((source, action)) = st.pending_ghosts.remove(&(engine as usize)) {
                    if source == (st.ffi.g_source_get_id)((st.ffi.g_main_current_source)())
                        && st.bridge.current_target(&action.context_id)
                        && !st.bridge.reload_config_if_changed()
                    {
                        apply_action_to_engine(&mut st, engine, &action);
                    }
                }
            }
        }
        0 // G_SOURCE_REMOVE
    }

    unsafe fn register_mode_properties(ffi: &IbusFfi, engine: *mut c_void, direct_mode: bool) {
        let props = (ffi.ibus_prop_list_new)();
        let (label_str, sym_str) = if direct_mode {
            (c"入力モード: 半角英数 (A)", c"A")
        } else {
            (c"入力モード: ひらがな (あ)", c"あ")
        };
        let label = (ffi.ibus_text_new_from_string)(label_str.as_ptr());
        let tip = (ffi.ibus_text_new_from_string)(c"クリックでひらがな / 半角英数を切替".as_ptr());
        let mode_prop = (ffi.ibus_property_new)(
            c"InputMode".as_ptr(),
            0, // PROP_TYPE_NORMAL
            label,
            c"".as_ptr(),
            tip,
            1,
            1,
            0,
            std::ptr::null_mut(),
        );
        let sym = (ffi.ibus_text_new_from_string)(sym_str.as_ptr());
        (ffi.ibus_property_set_symbol)(mode_prop, sym);
        (ffi.ibus_prop_list_append)(props, mode_prop);

        let cfg_label = (ffi.ibus_text_new_from_string)(c"Kaeru IME 設定を開く...".as_ptr());
        let cfg_tip = (ffi.ibus_text_new_from_string)(c"辞書・文字校・AI設定画面を開く".as_ptr());
        let cfg_prop = (ffi.ibus_property_new)(
            c"OpenSettings".as_ptr(),
            0,
            cfg_label,
            c"preferences-system".as_ptr(),
            cfg_tip,
            1,
            1,
            0,
            std::ptr::null_mut(),
        );
        (ffi.ibus_prop_list_append)(props, cfg_prop);
        (ffi.ibus_engine_register_properties)(engine, props);
        (ffi.ibus_engine_update_property)(engine, mode_prop);
    }

    unsafe extern "C" fn on_property_activate(
        engine: *mut c_void,
        prop_name: *const c_char,
        _prop_state: c_uint,
        _user_data: *mut c_void,
    ) {
        if prop_name.is_null() {
            return;
        }
        let Ok(name) = CStr::from_ptr(prop_name).to_str() else {
            return;
        };
        if name == "OpenSettings" {
            std::thread::spawn(crate::config::launch_settings_app);
            return;
        }
        if name == "InputMode" {
            let ctx_id = context_id_for_engine(engine);
            if let Some(lock) = NATIVE_STATE.get() {
                if let Ok(mut st) = lock.lock() {
                    if !st.bridge.current_target(&ctx_id) {
                        return;
                    }
                    let Ok(action) = st
                        .bridge
                        .input_action(&ctx_id, |b| Ok(b.toggle_direct_mode(&ctx_id)))
                    else {
                        return;
                    };
                    let direct = st.bridge.is_direct_mode(&ctx_id);
                    apply_action_to_engine(&mut st, engine, &action);
                    register_mode_properties(&st.ffi, engine, direct);
                }
            }
        }
    }

    unsafe extern "C" fn on_process_key_event(
        engine: *mut c_void,
        keyval: c_uint,
        keycode: c_uint,
        state: c_uint,
        _user_data: *mut c_void,
    ) -> c_int {
        let ctx_id = context_id_for_engine(engine);
        let Some(lock) = NATIVE_STATE.get() else {
            return 0;
        };
        let Ok(mut st) = lock.lock() else {
            return 0;
        };
        #[cfg(target_os = "linux")]
        if st.retiring || (!st.bridge.editing(&ctx_id) && st.pending()) {
            // Leave new keystrokes to the host. Existing preedits can still finish.
            return 0;
        }
        // FocusInId precedes daemon scope synchronization. Identical scopes produce
        // no set-content-type signal, so sample the local value at the first ordered key.
        if st.bridge.active_context.as_deref() != Some(&ctx_id) {
            let (mut purpose, mut hints) = (IBUS_INPUT_PURPOSE_PASSWORD, 0);
            (st.ffi.ibus_engine_get_content_type)(engine, &mut purpose, &mut hints);
            let Some(scope) = st.owner.scope(engine as usize, ScopeEvent::Key, purpose, hints) else {
                return 0;
            };
            let Some(client) = st.owner.client(engine as usize).map(str::to_owned) else {
                return 0;
            };
            st.bridge.set_os_scope(&ctx_id, scope);
            if scope == PrivacyMode::Sensitive {
                return 0;
            }
            st.bridge.set_client_app(&ctx_id, &client);
            st.bridge.focus_in(&ctx_id);
            if st.bridge.allows_host_text(&ctx_id) {
                // Subscribe without reading libibus's previous field buffer.
                (st.ffi.ibus_engine_get_surrounding_text)(
                    engine, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(),
                );
            }
            if st.bridge.current_target(&ctx_id) {
                register_mode_properties(&st.ffi, engine, st.bridge.is_direct_mode(&ctx_id));
            }
        }
        if !st.bridge.current_target(&ctx_id) {
            return 0;
        }
        let was_direct = st.bridge.is_direct_mode(&ctx_id);
        if let Some((old_gid, _)) = st.pending_ghosts.remove(&(engine as usize)) {
            if old_gid != 0 {
                (st.ffi.g_source_remove)(old_gid);
            }
        }
        match st
            .bridge
            .input_action(&ctx_id, |b| {
                b.process_key_event(&ctx_id, keyval, keycode, state)
            })
            .map_err(bridge_failure(Op::KeyEvent))
        {
            Ok(action) => {
                let now_direct = st.bridge.is_direct_mode(&ctx_id);
                if now_direct != was_direct {
                    register_mode_properties(&st.ffi, engine, now_direct);
                }
                (st.ffi.g_signal_stop_emission_by_name)(engine, c"process-key-event".as_ptr());
                if action.handled || action.commit_text.is_some() {
                    apply_action_to_engine(&mut st, engine, &action);
                    c_int::from(action.handled)
                } else {
                    if action.preedit.visible && action.preedit.ghost_display.is_some() {
                        // Defer pure-ghost rendering until the client inserts the English character.
                        let gid = (st.ffi.g_timeout_add)(
                            16,
                            on_deferred_ghost_timeout as *mut c_void,
                            engine,
                        );
                        if gid != 0 {
                            st.pending_ghosts.insert(engine as usize, (gid, action));
                        }
                    } else {
                        if action.dismiss_ui {
                            st.displayed_lookups.remove(&(engine as usize));
                            (st.ffi.ibus_engine_hide_auxiliary_text)(engine);
                            (st.ffi.ibus_engine_hide_lookup_table)(engine);
                            (st.ffi.ibus_engine_hide_preedit_text)(engine);
                        }
                        if action.dismiss_ui || action.poll_after_ms.is_some() {
                            update_poll_timer(&mut st, engine, &action);
                        }
                    }
                    0
                }
            }
            Err(_) => 0,
        }
    }

    unsafe extern "C" fn on_focus_in_id(
        engine: *mut c_void,
        object_path: *const c_char,
        client: *const c_char,
        _user_data: *mut c_void,
    ) {
        let as_str = |ptr: *const c_char| {
            if ptr.is_null() { "" } else { CStr::from_ptr(ptr).to_str().unwrap_or("") }
        };
        if let Some(lock) = NATIVE_STATE.get() {
            if let Ok(mut st) = lock.lock() {
                let NativeDaemonState { owner, bridge, .. } = &mut *st;
                owner.bind(bridge, engine as usize, as_str(object_path), as_str(client));
                cancel_poll(&mut st, engine);
                st.displayed_lookups.remove(&(engine as usize));
                if let Some((timer, _)) = st.pending_ghosts.remove(&(engine as usize)) {
                    (st.ffi.g_source_remove)(timer);
                }
                (st.ffi.ibus_engine_hide_auxiliary_text)(engine);
                (st.ffi.ibus_engine_hide_lookup_table)(engine);
                (st.ffi.ibus_engine_hide_preedit_text)(engine);
            }
        }
    }

    unsafe extern "C" fn on_focus_in(engine: *mut c_void, data: *mut c_void) {
        on_focus_in_id(engine, std::ptr::null(), std::ptr::null(), data);
    }

    unsafe extern "C" fn on_focus_out_id(
        engine: *mut c_void, path: *const c_char, _data: *mut c_void,
    ) {
        let path = if path.is_null() { None } else { CStr::from_ptr(path).to_str().ok() };
        close_focus(engine, path);
    }

    unsafe extern "C" fn on_destroy(engine: *mut c_void, _user_data: *mut c_void) {
        if let Some(lock) = NATIVE_STATE.get() {
            if let Ok(mut st) = lock.lock() {
                cancel_poll(&mut st, engine);
                st.displayed_lookups.remove(&(engine as usize));
                if let Some((id, _)) = st.pending_ghosts.remove(&(engine as usize)) {
                    (st.ffi.g_source_remove)(id);
                }
                let id = context_id_for_engine(engine);
                st.bridge.focus_out(&id);
                let NativeDaemonState { owner, bridge, .. } = &mut *st;
                owner.close(engine as usize, None);
                for guard in owner.protected.values_mut() {
                    if matches!(guard.at_blur, Some((e, _, _)) if e == engine as usize) {
                        guard.at_blur = None;
                    }
                }
                if let Some(field) = owner.fields.remove(&(engine as usize)) {
                    owner.detach(bridge, &id, field);
                }
            }
        }
    }

    unsafe extern "C" fn on_focus_out(engine: *mut c_void, _user_data: *mut c_void) {
        close_focus(engine, None);
    }

    unsafe fn close_focus(engine: *mut c_void, path: Option<&str>) {
        let ctx_id = context_id_for_engine(engine);
        if let Some(lock) = NATIVE_STATE.get() {
            if let Ok(mut st) = lock.lock() {
                if !st.owner.close(engine as usize, path) {
                    return;
                }
                if let Some((old_gid, _)) = st.pending_ghosts.remove(&(engine as usize)) {
                    if old_gid != 0 {
                        (st.ffi.g_source_remove)(old_gid);
                    }
                }
                let action = st.bridge.focus_out(&ctx_id);
                apply_action_to_engine(&mut st, engine, &action);
            }
        }
    }

    unsafe extern "C" fn on_reset(engine: *mut c_void, _user_data: *mut c_void) {
        let ctx_id = context_id_for_engine(engine);
        if let Some(lock) = NATIVE_STATE.get() {
            if let Ok(mut st) = lock.lock() {
                if let Some((old_gid, _)) = st.pending_ghosts.remove(&(engine as usize)) {
                    if old_gid != 0 {
                        (st.ffi.g_source_remove)(old_gid);
                    }
                }
                let action = st.bridge.reset(&ctx_id);
                apply_action_to_engine(&mut st, engine, &action);
            }
        }
    }

    unsafe extern "C" fn on_set_surrounding_text(
        engine: *mut c_void,
        text: *mut c_void,
        cursor_pos: c_uint,
        _anchor_pos: c_uint,
        _user_data: *mut c_void,
    ) {
        if text.is_null() {
            return;
        }
        let ctx_id = context_id_for_engine(engine);
        if let Some(lock) = NATIVE_STATE.get() {
            if let Ok(mut st) = lock.lock() {
                if !st.bridge.current_target(&ctx_id) {
                    return;
                }
                st.bridge.reload_config_if_changed();
                if !st.bridge.allows_host_text(&ctx_id) {
                    return;
                }
                let c_ptr = (st.ffi.ibus_text_get_text)(text);
                if !c_ptr.is_null() {
                    if let Ok(s) = CStr::from_ptr(c_ptr).to_str() {
                        if st.bridge.set_surrounding_text(&ctx_id, s, cursor_pos) {
                            cancel_poll(&mut st, engine);
                            st.displayed_lookups.remove(&(engine as usize));
                            (st.ffi.ibus_engine_hide_auxiliary_text)(engine);
                            (st.ffi.ibus_engine_hide_lookup_table)(engine);
                            (st.ffi.ibus_engine_hide_preedit_text)(engine);
                        }
                    }
                }
            }
        }
    }

    unsafe extern "C" fn on_set_content_type(
        engine: *mut c_void,
        purpose: c_uint,
        hints: c_uint,
        _user_data: *mut c_void,
    ) {
        let ctx_id = context_id_for_engine(engine);
        if let Some(lock) = NATIVE_STATE.get() {
            if let Ok(mut st) = lock.lock() {
                let Some(scope) = st.owner.scope(engine as usize, ScopeEvent::Report, purpose, hints) else {
                    return;
                };
                // A scope signal can revoke immediately, but never activates a field.
                if scope == PrivacyMode::Normal {
                    return;
                }
                if let Some((id, _)) = st.pending_ghosts.remove(&(engine as usize)) {
                    (st.ffi.g_source_remove)(id);
                }
                let action = st.bridge.set_os_scope(&ctx_id, scope);
                apply_action_to_engine(&mut st, engine, &action);
            }
        }
    }

    unsafe extern "C" fn on_candidate_clicked(
        engine: *mut c_void,
        index: c_uint,
        _button: c_uint,
        _state: c_uint,
        _user_data: *mut c_void,
    ) {
        let ctx_id = context_id_for_engine(engine);
        if let Some(lock) = NATIVE_STATE.get() {
            if let Ok(mut st) = lock.lock() {
                // IBus supplies only the row. Never infer its list from controller state.
                let Some(&id) = st.displayed_lookups.get(&(engine as usize)) else {
                    return;
                };
                if let Ok(action) = st
                    .bridge
                    .native_click(&ctx_id, index as usize, id)
                    .map_err(bridge_failure(Op::CandidateClicked))
                {
                    if action.handled {
                        apply_action_to_engine(&mut st, engine, &action);
                    }
                }
            }
        }
    }

    unsafe extern "C" fn on_page_up(engine: *mut c_void, _user_data: *mut c_void) {
        let ctx_id = context_id_for_engine(engine);
        if let Some(lock) = NATIVE_STATE.get() {
            if let Ok(mut st) = lock.lock() {
                let action = st.bridge.page_step(&ctx_id, -1);
                if action.handled {
                    apply_action_to_engine(&mut st, engine, &action);
                }
            }
        }
    }

    unsafe extern "C" fn on_page_down(engine: *mut c_void, _user_data: *mut c_void) {
        let ctx_id = context_id_for_engine(engine);
        if let Some(lock) = NATIVE_STATE.get() {
            if let Ok(mut st) = lock.lock() {
                let action = st.bridge.page_step(&ctx_id, 1);
                if action.handled {
                    apply_action_to_engine(&mut st, engine, &action);
                }
            }
        }
    }

    unsafe extern "C" fn on_cursor_up(engine: *mut c_void, _user_data: *mut c_void) {
        let ctx_id = context_id_for_engine(engine);
        if let Some(lock) = NATIVE_STATE.get() {
            if let Ok(mut st) = lock.lock() {
                let action = st.bridge.cursor_step(&ctx_id, -1);
                if action.handled {
                    apply_action_to_engine(&mut st, engine, &action);
                }
            }
        }
    }

    unsafe extern "C" fn on_cursor_down(engine: *mut c_void, _user_data: *mut c_void) {
        let ctx_id = context_id_for_engine(engine);
        if let Some(lock) = NATIVE_STATE.get() {
            if let Ok(mut st) = lock.lock() {
                let action = st.bridge.cursor_step(&ctx_id, 1);
                if action.handled {
                    apply_action_to_engine(&mut st, engine, &action);
                }
            }
        }
    }

    unsafe extern "C" fn on_create_engine(
        factory: *mut c_void,
        engine_name: *const c_char,
        _user_data: *mut c_void,
    ) -> *mut c_void {
        let Some(lock) = NATIVE_STATE.get() else {
            return std::ptr::null_mut();
        };
        let Ok(mut st) = lock.lock() else {
            return std::ptr::null_mut();
        };
        st.engine_seq += 1;
        let seq = st.engine_seq;
        let path = CString::new(format!("/org/freedesktop/IBus/Engine/Kaeru/{seq}")).unwrap();
        let name_c = if engine_name.is_null() {
            c"kaeru-ime".as_ptr()
        } else {
            let s = CStr::from_ptr(engine_name).to_string_lossy();
            if s.is_empty() {
                c"kaeru-ime".as_ptr()
            } else {
                engine_name
            }
        };
        let eng = (st.ffi.g_object_new)(
            (st.ffi.ibus_engine_get_type)(),
            c"engine-name".as_ptr(), name_c,
            c"object-path".as_ptr(), path.as_ptr(),
            c"connection".as_ptr(), st.connection as *mut c_void,
            c"has-focus-id".as_ptr(), 1 as c_int,
            std::ptr::null::<c_char>(),
        );
        if eng.is_null() {
            return std::ptr::null_mut();
        }
        let connect = st.ffi.g_signal_connect_data;
        connect(
            eng,
            c"process-key-event".as_ptr(),
            on_process_key_event as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        connect(
            eng,
            c"focus-out-id".as_ptr(),
            on_focus_out_id as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        connect(
            eng,
            c"focus-in-id".as_ptr(),
            on_focus_in_id as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        connect(
            eng,
            c"focus-in".as_ptr(),
            on_focus_in as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        connect(
            eng,
            c"destroy".as_ptr(),
            on_destroy as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        connect(
            eng,
            c"focus-out".as_ptr(),
            on_focus_out as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        connect(
            eng,
            c"reset".as_ptr(),
            on_reset as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        connect(
            eng,
            c"set-content-type".as_ptr(),
            on_set_content_type as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        connect(
            eng,
            c"set-surrounding-text".as_ptr(),
            on_set_surrounding_text as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        connect(
            eng,
            c"candidate-clicked".as_ptr(),
            on_candidate_clicked as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        connect(
            eng,
            c"page-up".as_ptr(),
            on_page_up as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        connect(
            eng,
            c"page-down".as_ptr(),
            on_page_down as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        connect(
            eng,
            c"cursor-up".as_ptr(),
            on_cursor_up as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        connect(
            eng,
            c"cursor-down".as_ptr(),
            on_cursor_down as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        connect(
            eng,
            c"property-activate".as_ptr(),
            on_property_activate as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        );
        (st.ffi.g_signal_stop_emission_by_name)(factory, c"create-engine".as_ptr());
        eng
    }

    pub(super) fn start(mut bridge: IbusBridge) -> Result<unsafe extern "C" fn(), Cause> {
        unsafe {
            bridge.confirm_delivery = true;
            let ffi = load_ibus_ffi()?;
            (ffi.ibus_init)();
            let bus = (ffi.ibus_bus_new)();
            if bus.is_null() || (ffi.ibus_bus_is_connected)(bus) == 0 {
                return Err(Cause::IbusUnavailable);
            }
            let conn = (ffi.ibus_bus_get_connection)(bus);
            if conn.is_null() {
                return Err(Cause::IbusUnavailable);
            }
            let factory = (ffi.ibus_factory_new)(conn);
            if factory.is_null() {
                return Err(Cause::IbusRegistration);
            }
            let connect = ffi.g_signal_connect_data;
            let register_comp = ffi.ibus_bus_register_component;
            let request_name = ffi.ibus_bus_request_name;
            let comp_new = ffi.ibus_component_new;
            let desc_new = ffi.ibus_engine_desc_new;
            let comp_add_engine = ffi.ibus_component_add_engine;
            let main_loop = ffi.ibus_main;
            #[cfg(target_os = "linux")]
            let install = crate::admission::root().or_else(|| {
                let exe = std::env::current_exe().ok()?;
                (exe == std::path::Path::new(crate::admission::deb::IME))
                    .then(|| deb_root().to_owned())
            });
            #[cfg(target_os = "linux")]
            let timeout = ffi.g_timeout_add;

            let _ = NATIVE_STATE.set(Mutex::new(NativeDaemonState {
                ffi,
                #[cfg(target_os = "linux")]
                bus: bus as usize,
                connection: conn as usize,
                engine_seq: 0,
                #[cfg(target_os = "linux")]
                install: install.clone(),
                #[cfg(target_os = "linux")]
                retiring: false,
                owner: FocusOwner::default(),
                bridge,
                pending_timers: HashMap::new(),
                displayed_lookups: HashMap::new(),
                pending_ghosts: HashMap::new(),
            }));
            connect(
                factory,
                c"create-engine".as_ptr(),
                on_create_engine as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            );

            let comp = comp_new(
                c"org.freedesktop.IBus.KaeruIme".as_ptr(),
                c"Kaeru IME".as_ptr(),
                concat!(env!("CARGO_PKG_VERSION"), "\0").as_ptr().cast(),
                c"BSD-3-Clause".as_ptr(),
                c"Kaeru IME".as_ptr(),
                c"https://github.com/yuru-lab/kaeru-ime".as_ptr(),
                c"kaeru-ime".as_ptr(),
                c"kaeru-ime".as_ptr(),
            );
            let runtime_layout = if detect_system_xkb_layout() == "jp" {
                c"jp"
            } else {
                c"default"
            };
            let desc = desc_new(
                c"kaeru-ime".as_ptr(),
                c"Kaeru IME".as_ptr(),
                c"Local-first Japanese AI IME".as_ptr(),
                c"ja".as_ptr(),
                c"BSD-3-Clause".as_ptr(),
                c"Kaeru IME".as_ptr(),
                c"kaeru-settings".as_ptr(),
                runtime_layout.as_ptr(),
            );
            comp_add_engine(comp, desc);
            if register_comp(bus, comp) == 0 {
                return Err(Cause::IbusRegistration);
            }
            let _owner = request_name(bus, c"org.freedesktop.IBus.KaeruIme".as_ptr(), 0);
            #[cfg(target_os = "linux")]
            if let Some(root) = install {
                // Only the primary owner (or existing owner) may signal registration.
                if !matches!(_owner, 1 | 4)
                    || timeout(100, on_update_timeout as *mut c_void, std::ptr::null_mut()) == 0
                {
                    return Err(Cause::IbusRegistration);
                }
                if std::env::var_os("KAERU_RESTORE_IBUS").as_deref() == Some(std::ffi::OsStr::new("1")) {
                    let state = NATIVE_STATE.get().ok_or(Cause::IbusUnavailable)?
                        .lock().map_err(|_| Cause::IbusUnavailable)?;
                    if state.kaeru_selected().is_none() {
                        // The factory can answer CreateEngine only after we enter the main loop.
                        (state.ffi.select_engine)(
                            bus, c"kaeru-ime".as_ptr(), 5000, std::ptr::null_mut(), None, std::ptr::null_mut(),
                        );
                    }
                }
                if root != deb_root() {
                    crate::admission::registered(&root).map_err(|e| Cause::from_io(&e))?;
                }
            }
            Ok(main_loop)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use ScopeEvent::{Key, Report};

        #[test]
        fn scope_requires_a_real_current_field_and_survives_refocus() {
            let path = "/org/freedesktop/IBus/InputContext_42";
            let other = "/org/freedesktop/IBus/InputContext_43";
            let mut owner = FocusOwner::default();
            for (id, client) in [(path, "dummy"), (path, "fake-client"), ("", "test"), ("other", "test")] {
                owner.focus(1, id, client);
                assert_eq!(owner.scope(1, Report, 0, 2), None);
            }
            for first in [true, false] {
                assert_eq!(owner.focus(1, path, "test"), first);
                assert_eq!(owner.scope(1, Report, 0, 2), Some(PrivacyMode::Normal));
                assert!(!owner.close(1, Some(other)));
                assert_eq!(owner.scope(2, Report, 0, 2), None);
                assert!(owner.close(1, Some(path)));
                assert_eq!(owner.scope(1, Report, 0, 2), None);
            }
        }

        #[test]
        fn shared_engine_preserves_confirmed_words_and_isolates_host_text() {
            let mut bridge = crate::ibus::tests::make_bridge(false);
            let mut owner = FocusOwner::default();
            let slot = context_id_for_engine(std::ptr::dangling_mut::<c_void>());
            let bind = |owner: &mut FocusOwner, bridge: &mut IbusBridge, field, hints| {
                let path = format!("/org/freedesktop/IBus/InputContext_{field}");
                owner.bind(bridge, 1, &path, "client");
                bridge.set_os_scope(&slot, owner.scope(1, Report, 0, hints).unwrap());
                bridge.focus_in(&slot);
            };
            bind(&mut owner, &mut bridge, 1, 2);
            let word = bridge.contexts[&slot].learning_revoked.clone();
            bind(&mut owner, &mut bridge, 2, IBUS_INPUT_HINT_PRIVATE);
            assert!(!bridge.allows_host_text(&slot));
            assert!(!word.load(std::sync::atomic::Ordering::Acquire));
            bind(&mut owner, &mut bridge, 1, IBUS_INPUT_HINT_PRIVATE);
            assert!(word.load(std::sync::atomic::Ordering::Acquire));
            bind(&mut owner, &mut bridge, 3, 2);
            assert!(bridge.allows_host_text(&slot));
            let pending = bridge.contexts[&slot].learning_revoked.clone();
            owner.close(1, None);
            bridge.focus_out(&slot);
            let late = owner.scope(1, Report, IBUS_INPUT_PURPOSE_PIN, 0).unwrap();
            bridge.set_os_scope(&slot, late);
            assert!(pending.load(std::sync::atomic::Ordering::Acquire));
        }

        #[test]
        fn a_delayed_public_signal_never_reopens_a_protected_path() {
            let path = "/org/freedesktop/IBus/InputContext_1";
            let other = "/org/freedesktop/IBus/InputContext_2";
            let mut owner = FocusOwner::default();
            owner.focus(1, path, "test");
            assert_eq!(owner.scope(1, Report, 0, IBUS_INPUT_HINT_PRIVATE), Some(PrivacyMode::Private));
            assert_eq!(owner.scope(1, Report, 0, 2), Some(PrivacyMode::Private));
            assert_eq!(owner.scope(1, Report, IBUS_INPUT_PURPOSE_PIN, 0), Some(PrivacyMode::Sensitive));
            assert!(owner.close(1, Some(path)));
            assert!(owner.focus(1, other, "test"));
            assert_eq!(owner.scope(1, Report, 0, 0), Some(PrivacyMode::Private));
            assert_eq!(owner.scope(1, Report, 0, 2), Some(PrivacyMode::Normal));
            owner.focus(2, path, "test");
            assert_eq!(owner.scope(2, Report, 0, 2), Some(PrivacyMode::Sensitive));
        }

        #[test]
        fn moving_a_field_retires_the_previous_engine_and_carries_its_revocation() {
            let mut bridge = crate::ibus::tests::make_bridge(false);
            let mut owner = FocusOwner::default();
            let path = "/org/freedesktop/IBus/InputContext_12";
            let first = context_id_for_engine(std::ptr::dangling_mut::<c_void>());
            let second = context_id_for_engine(std::ptr::without_provenance_mut(2));
            owner.bind(&mut bridge, 1, path, "client");
            bridge.focus_in(&first);
            let word = bridge.contexts[&first].learning_revoked.clone();
            owner.bind(&mut bridge, 2, path, "client");
            assert!(!bridge.contexts.contains_key(&first));
            let pin = owner.scope(2, Report, IBUS_INPUT_PURPOSE_PIN, 0).unwrap();
            bridge.set_os_scope(&second, pin);
            assert!(word.load(std::sync::atomic::Ordering::Acquire));
            owner.scope(2, Report, 0, 2);
            assert!(owner.close(2, Some(path)));
            owner.bind(&mut bridge, 2, path, "client");
            assert_eq!(owner.scope(1, Report, 9, 0), None);
            assert_eq!(owner.scope(1, Key, 0, 2), None);
            assert_eq!(owner.scope(2, Key, 0, 2), Some(PrivacyMode::Private));
        }

        #[test]
        fn only_an_attributed_return_can_resume_private_input() {
            let path = "/org/freedesktop/IBus/InputContext_12";
            let blocked = Some(PrivacyMode::Sensitive);
            let returning = || {
                let mut owner = FocusOwner::default();
                owner.focus(1, path, "client");
                assert_eq!(owner.scope(1, Report, 9, 0), blocked);
                assert_eq!(owner.scope(1, Report, 0, 2), blocked);
                owner
            };
            let mut owner = returning();
            assert!(!owner.close(1, Some("/org/freedesktop/IBus/InputContext_012")));
            assert!(owner.close(1, Some(path)));
            owner.focus(1, path, "client");
            assert!(owner.close(1, Some(path))); // No keys or duplicate scope reports.
            owner.focus(1, path, "client");
            assert_eq!(owner.scope(1, Report, 0, 2), blocked);
            assert_eq!(owner.scope(1, Key, 0, 2), Some(PrivacyMode::Private));
            assert_eq!(owner.scope(1, Report, 8, 0), blocked);

            for scenario in ["no-out", "legacy", "client", "engine", "duplicate", "revoked",
                             "late", "mismatch", "default", "cache-only"] {
                let mut owner = returning();
                match scenario {
                    "cache-only" => {
                        owner.scope(1, Report, 8, 0);
                        assert_eq!(owner.scope(1, Key, 0, 2), blocked);
                    }
                    "default" => assert_eq!(owner.scope(1, Report, 0, 0), blocked),
                    _ => {}
                }
                if scenario != "no-out" {
                    assert!(owner.close(1, (scenario != "legacy").then_some(path)));
                }
                if scenario == "late" {
                    owner.scope(1, Report, 9, 0);
                }
                let engine = if scenario == "engine" { 2 } else { 1 };
                owner.focus(engine, path, if scenario == "client" { "other" } else { "client" });
                match scenario {
                    "duplicate" => { owner.focus(1, path, "client"); }
                    "revoked" => { owner.scope(1, Report, 0, IBUS_INPUT_HINT_HIDDEN_TEXT); }
                    "mismatch" => assert_eq!(owner.scope(1, Key, 0, 1), blocked),
                    "default" => assert_eq!(owner.scope(1, Key, 0, 0), blocked),
                    _ => {}
                }
                assert_eq!(owner.scope(engine, Report, 0, 2), blocked, "{scenario}");
                assert_eq!(owner.scope(engine, Key, 0, 2), blocked, "{scenario}");
            }
        }

        #[test]
        fn replacement_requires_the_exact_unicode_tail_and_no_selection() {
            let matches = |cursor, anchor, n, expected| {
                deletion_matches("左🍵東京右", cursor, anchor, n, expected)
            };
            assert!(matches(4, 4, 3, Some("🍵東京")));
            assert!(!matches(4, 3, 3, Some("🍵東京")));
            assert!(!matches(4, 4, 3, Some("🍵大阪")));
            assert!(!matches(4, 4, 2, Some("🍵東京")));
            assert!(!matches(4, 4, 3, None));
            assert!(!matches(2, 2, 3, Some("🍵東京")));
            assert!(!matches(6, 6, 2, Some("京右")));
        }

        #[test]
        fn focus_loss_can_only_commit_typed_text() {
            let span = |text: &str, ghost| PreeditSpan {
                text: text.into(),
                focused: false,
                ghost,
                no_underline: false,
            };
            let mut view = PreeditView {
                visible: true,
                text: "入力".into(),
                spans: vec![span("入力", false)],
                ..Default::default()
            };
            assert_eq!(native_preedit(&view, false).mode, 0);
            let ordinary = native_preedit(&view, true);
            assert_eq!(
                (ordinary.text, ordinary.mode, ordinary.pill),
                ("入力", 1, None)
            );
            view.text.push('中');
            view.spans.push(span("中", true));
            let mixed = native_preedit(&view, true);
            assert_eq!(
                (mixed.text, mixed.mode, mixed.pill),
                ("入力", 1, Some("入力中"))
            );
            assert_eq!(mixed.spans.len(), 1);
            view.text = "put".into();
            view.spans = vec![span("put", true)];
            view.ghost_display = Some("input".into());
            let ghost = native_preedit(&view, true);
            assert_eq!(
                (ghost.text, ghost.mode, ghost.pill),
                ("put", 0, Some("input"))
            );
        }

        #[test]
        fn preedit_underline_is_single_except_focused_multi_clause() {
            let mk = |text: &str, focused: bool, ghost: bool, no_underline: bool| PreeditSpan {
                text: text.into(),
                focused,
                ghost,
                no_underline,
            };
            // Composing / single-segment converting / ghost / no_underline
            assert_eq!(
                preedit_underline_kind(&mk("かお", false, false, false), false),
                Some(IBUS_ATTR_UNDERLINE_SINGLE)
            );
            assert_eq!(
                preedit_underline_kind(&mk("顔", true, false, false), false),
                Some(IBUS_ATTR_UNDERLINE_SINGLE)
            );
            assert_eq!(
                preedit_underline_kind(&mk("ns", false, true, false), true),
                None
            );
            assert_eq!(
                preedit_underline_kind(&mk("test", true, false, true), true),
                None
            );
            // Multi-segment converting: focused gets DOUBLE, unfocused gets SINGLE
            assert_eq!(
                preedit_underline_kind(&mk("今日は", true, false, false), true),
                Some(IBUS_ATTR_UNDERLINE_DOUBLE)
            );
            assert_eq!(
                preedit_underline_kind(&mk("晴れ", false, false, false), true),
                Some(IBUS_ATTR_UNDERLINE_SINGLE)
            );
            // Empty / ghost / no_underline spans do not count as multiple clauses
            assert!(!has_multiple_underlined_clauses(&[
                mk("入力", true, false, false),
                mk("中", false, true, false),
                mk("", false, false, false),
            ]));
            assert!(has_multiple_underlined_clauses(&[
                mk("今日は", true, false, false),
                mk("晴れ", false, false, false),
            ]));
        }

        #[test]
        fn ibus_tab_aux_formats_active_tab_and_hides_single_tab() {
            assert_eq!(format_ibus_tab_aux(&[], 0), None);
            assert_eq!(format_ibus_tab_aux(&["標準".into()], 0), None);
            let tabs = vec!["標準".into(), "単漢字".into(), "記号".into()];
            assert_eq!(
                format_ibus_tab_aux(&tabs, 0).as_deref(),
                Some("[標準]  単漢字  記号")
            );
            assert_eq!(
                format_ibus_tab_aux(&tabs, 2).as_deref(),
                Some("標準  単漢字  [記号]")
            );
            assert_eq!(
                format_ibus_tab_aux(&tabs, 99).as_deref(),
                Some("標準  単漢字  [記号]")
            );
        }
    }
}

/// Returns the installation to relaunch only after an idle retirement.
pub fn run_ibus_daemon_component(bridge: IbusBridge) -> Result<Option<(std::path::PathBuf, bool)>, Cause> {
    let start = std::time::Instant::now();
    #[cfg(unix)]
    let result = native_ibus::start(bridge);
    #[cfg(not(unix))]
    let result: Result<unsafe extern "C" fn(), Cause> = {
        drop(bridge);
        Err(Cause::UnsupportedPlatform)
    };
    let elapsed = start.elapsed();
    let main_loop = result.inspect_err(|&cause| {
        log(LogEvent::StartupFailed {
            step: Step::Ibus,
            elapsed,
            cause,
        });
    })?;
    log(LogEvent::StartupStep {
        step: Step::Ibus,
        elapsed,
        outcome: Outcome::Ok,
    });
    log(LogEvent::Ready);
    unsafe { main_loop() };
    #[cfg(target_os = "linux")]
    return native_ibus::retired_install();
    #[cfg(not(target_os = "linux"))]
    Ok(None)
}
