//! Panic-safe C-ABI bridge for Kaeru IME Pure Rust v2 engine.
//!
//! Designed for thin native frontends that embed `kaeru-engine` in-process without spawning
//! a daemon:
//! - iOS Keyboard Extension (`platforms/ios/`, `<= 48 MiB` Jetsam budget)
//! - macOS Swift InputMethodKit / app integrations
//! - Android JNI (`aarch64-linux-android`)
//!
//! Safety invariants:
//! - Every `extern "C"` entrypoint wraps its body in `std::panic::catch_unwind` and never
//!   unwinds across FFI.
//! - Every raw pointer is checked for null and UTF-8 validity before dereferencing.
//! - Every returned `*mut c_char` is allocated via `CString::into_raw` (interior NULs stripped)
//!   and must be released with `kaeru_string_free`.
//! - `kaeru_engine_cancel` and `kaeru_engine_state` never wait on the inference mutex, so they
//!   are safe to invoke on the UI thread while a background worker runs conversion/prediction.

use kaeru_engine::{
    CandidateItem, ConvertRequest, EngineConfig, EnglishAssist, KanjiReadingsTable,
    LexicalPredictor, NeuralAssets, NeuralLexicons, PredictRequest, ResidentEngine, ResidentState,
    TankanjiIndex, VocabTrie,
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ffi::{c_char, CStr, CString};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Resident engine lifecycle state matching `KaeruEngineState` in `kaeru_engine_ffi.h`.
pub const KAERU_STATE_DISABLED: u8 = 0;
pub const KAERU_STATE_DORMANT: u8 = 1;
pub const KAERU_STATE_LOADED: u8 = 2;
pub const KAERU_STATE_FAILED: u8 = 3;

const MAX_IN_MEMORY_COMMITS: usize = 2048;

struct CancelSlot {
    generation: u64,
    active_flag: Arc<AtomicBool>,
}

struct EngineState {
    resident: ResidentEngine,
    low_memory: bool,
    commit_counts: HashMap<(String, String), u32>,
}

/// Opaque thread-safe handle exposed to C/Swift/JNI callers.
pub struct KaeruEngineHandle {
    cancel_slot: Mutex<CancelSlot>,
    cached_state: AtomicU8,
    engine: Mutex<EngineState>,
}

impl KaeruEngineHandle {
    fn sync_state(&self, state: ResidentState) {
        self.cached_state.store(state_to_u8(state), Ordering::Release);
    }

    /// Signal immediate cooperative cancellation without waiting on `self.engine`.
    fn signal_cancel(&self) {
        if let Ok(mut slot) = self.cancel_slot.lock() {
            slot.generation = slot.generation.wrapping_add(1);
            slot.active_flag.store(true, Ordering::Release);
        }
    }

    fn current_cancel_gen(&self) -> u64 {
        self.cancel_slot
            .lock()
            .map(|slot| slot.generation)
            .unwrap_or(0)
    }

    /// Atomically install a fresh cancel flag if no `cancel()` arrived since `entry_gen`.
    fn arm_cancel_flag(&self, entry_gen: u64) -> Option<Arc<AtomicBool>> {
        let mut slot = self.cancel_slot.lock().ok()?;
        if slot.generation != entry_gen {
            return None;
        }
        let flag = Arc::new(AtomicBool::new(false));
        slot.active_flag = Arc::clone(&flag);
        Some(flag)
    }
}

#[inline]
fn state_to_u8(state: ResidentState) -> u8 {
    match state {
        ResidentState::Disabled => KAERU_STATE_DISABLED,
        ResidentState::Dormant => KAERU_STATE_DORMANT,
        ResidentState::Loaded => KAERU_STATE_LOADED,
        ResidentState::Failed => KAERU_STATE_FAILED,
    }
}

fn into_c_string(s: String) -> *mut c_char {
    let clean = if s.contains('\0') {
        s.replace('\0', "")
    } else {
        s
    };
    match CString::new(clean) {
        Ok(cs) => cs.into_raw(),
        Err(_) => ptr::null_mut(),
    }
}

unsafe fn set_out_error(out_error: *mut *mut c_char, msg: String) {
    if !out_error.is_null() {
        *out_error = into_c_string(msg);
    }
}

unsafe fn cstr_to_str<'a>(ptr: *const c_char, field: &str) -> Result<&'a str, String> {
    if ptr.is_null() {
        return Err(format!("{field} must not be NULL"));
    }
    CStr::from_ptr(ptr)
        .to_str()
        .map_err(|e| format!("{field} is not valid UTF-8: {e}"))
}

unsafe fn optional_cstr_to_str<'a>(
    ptr: *const c_char,
    field: &str,
) -> Result<Option<&'a str>, String> {
    if ptr.is_null() {
        return Ok(None);
    }
    let s = CStr::from_ptr(ptr)
        .to_str()
        .map_err(|e| format!("{field} is not valid UTF-8: {e}"))?;
    if s.is_empty() {
        Ok(None)
    } else {
        Ok(Some(s))
    }
}

fn default_max_candidates() -> usize {
    8
}

fn default_convert_budget_ms() -> u32 {
    250
}

fn default_allow_typos() -> bool {
    true
}

fn default_predict_limit() -> usize {
    6
}

fn default_predict_budget_ms() -> u32 {
    120
}

#[derive(Deserialize)]
struct FfiConvertRequest {
    reading: String,
    #[serde(default)]
    left_context: String,
    #[serde(default)]
    raw_ascii: String,
    #[serde(default)]
    private: bool,
    #[serde(default = "default_max_candidates")]
    max_candidates: usize,
    #[serde(default = "default_convert_budget_ms")]
    budget_ms: u32,
    #[serde(default = "default_allow_typos")]
    allow_typos: bool,
}

#[derive(Deserialize)]
struct FfiPredictRequest {
    prefix_reading: String,
    #[serde(default)]
    left_context: String,
    #[serde(default)]
    private: bool,
    #[serde(default = "default_predict_limit")]
    limit: usize,
    #[serde(default = "default_predict_budget_ms")]
    budget_ms: u32,
}

#[derive(Serialize)]
struct FfiCandidate {
    text: String,
    source: String,
    score: f32,
    reading_verified: bool,
}

impl From<CandidateItem> for FfiCandidate {
    fn from(c: CandidateItem) -> Self {
        Self {
            text: c.text,
            source: c.source,
            score: if c.score.is_finite() { c.score } else { 0.0 },
            reading_verified: c.reading_verified,
        }
    }
}

#[derive(Serialize)]
struct FfiResponse {
    ok: bool,
    candidates: Vec<FfiCandidate>,
    elapsed_us: u64,
    cancelled: bool,
    error: Option<String>,
}

fn serialize_response(resp: FfiResponse) -> *mut c_char {
    let json = serde_json::to_string(&resp).unwrap_or_else(|e| {
        format!(
            "{{\"ok\":false,\"candidates\":[],\"elapsed_us\":0,\"cancelled\":false,\"error\":\"serialization error: {e}\"}}"
        )
    });
    into_c_string(json)
}

fn error_response(msg: impl Into<String>) -> *mut c_char {
    serialize_response(FfiResponse {
        ok: false,
        candidates: Vec::new(),
        elapsed_us: 0,
        cancelled: false,
        error: Some(msg.into()),
    })
}

fn cancelled_response(elapsed_us: u64) -> *mut c_char {
    serialize_response(FfiResponse {
        ok: true,
        candidates: Vec::new(),
        elapsed_us,
        cancelled: true,
        error: None,
    })
}

fn open_inner(
    lexicon_dir: &str,
    model_dir: Option<&str>,
    cpu_threads: u32,
    low_memory: bool,
) -> Result<KaeruEngineHandle, String> {
    if lexicon_dir.is_empty() {
        return Err("lexicon_dir must not be empty".into());
    }
    let lex_dir = Path::new(lexicon_dir);
    let kanji_path = lex_dir.join("kanji_readings.klex");
    let vocab_path = lex_dir.join("vocab_trie.klex");
    let kanji = KanjiReadingsTable::open(&kanji_path)
        .map_err(|e| format!("failed to open {}: {e}", kanji_path.display()))?;
    let vocab = VocabTrie::open(&vocab_path)
        .map_err(|e| format!("failed to open {}: {e}", vocab_path.display()))?;
    let tankanji = Arc::new(TankanjiIndex::from_kanji_table(&kanji));
    let english = if low_memory {
        None
    } else {
        EnglishAssist::load_from_dir(lex_dir).ok()
    };
    let lexical = Arc::new(LexicalPredictor::new(kanji, vocab, english));

    let effective_threads = if low_memory && cpu_threads == 0 {
        1
    } else {
        cpu_threads as usize
    };
    let config = EngineConfig {
        cpu_threads: effective_threads,
        ..EngineConfig::default()
    };

    let mut resident = match model_dir {
        Some(m_str) => {
            let m_dir = Path::new(m_str);
            let assets = NeuralAssets::from_dir(m_dir);
            assets.validate_headers()?;
            let lexicons = if low_memory {
                Arc::new(NeuralLexicons::empty())
            } else {
                Arc::new(NeuralLexicons::open(lex_dir, Some(m_dir))?)
            };
            ResidentEngine::new_dormant(assets, lexicons, tankanji, lexical, config)
        }
        None => ResidentEngine::new_disabled(None, None, tankanji, lexical, config),
    };

    if !low_memory && !resident.is_disabled() {
        resident.get()?;
    }

    let initial_state = state_to_u8(resident.state());
    Ok(KaeruEngineHandle {
        cancel_slot: Mutex::new(CancelSlot {
            generation: 0,
            active_flag: Arc::new(AtomicBool::new(false)),
        }),
        cached_state: AtomicU8::new(initial_state),
        engine: Mutex::new(EngineState {
            resident,
            low_memory,
            commit_counts: HashMap::new(),
        }),
    })
}

/// Open a resident Kaeru IME engine. See `include/kaeru_engine_ffi.h` for contract details.
///
/// # Safety
/// - `lexicon_dir` must be a valid NUL-terminated UTF-8 C string (non-NULL).
/// - `model_dir` must be NULL or a valid NUL-terminated UTF-8 C string.
/// - `out_error` must be NULL or a valid writable pointer to `*mut c_char`.
#[no_mangle]
pub unsafe extern "C" fn kaeru_engine_open(
    lexicon_dir: *const c_char,
    model_dir: *const c_char,
    cpu_threads: u32,
    low_memory: bool,
    out_error: *mut *mut c_char,
) -> *mut KaeruEngineHandle {
    if !out_error.is_null() {
        *out_error = ptr::null_mut();
    }
    let res = catch_unwind(AssertUnwindSafe(|| {
        let lex = cstr_to_str(lexicon_dir, "lexicon_dir")?;
        let model = optional_cstr_to_str(model_dir, "model_dir")?;
        open_inner(lex, model, cpu_threads, low_memory)
    }));
    match res {
        Ok(Ok(handle)) => Box::into_raw(Box::new(handle)),
        Ok(Err(err)) => {
            set_out_error(out_error, err);
            ptr::null_mut()
        }
        Err(_) => {
            set_out_error(out_error, "internal panic in kaeru_engine_open".into());
            ptr::null_mut()
        }
    }
}

/// Convert a reading to ranked candidates. See `include/kaeru_engine_ffi.h`.
///
/// # Safety
/// - `handle` must be a valid handle returned by `kaeru_engine_open` (or NULL).
/// - `req_json` must be a valid NUL-terminated UTF-8 JSON C string (or NULL).
#[no_mangle]
pub unsafe extern "C" fn kaeru_engine_convert_json(
    handle: *mut KaeruEngineHandle,
    req_json: *const c_char,
) -> *mut c_char {
    let res = catch_unwind(AssertUnwindSafe(|| {
        if handle.is_null() {
            return error_response("handle is NULL");
        }
        let raw = match cstr_to_str(req_json, "req_json") {
            Ok(s) => s,
            Err(e) => return error_response(e),
        };
        let ffi_req: FfiConvertRequest = match serde_json::from_str(raw) {
            Ok(r) => r,
            Err(e) => return error_response(format!("invalid convert JSON: {e}")),
        };
        if ffi_req.reading.is_empty() {
            return serialize_response(FfiResponse {
                ok: true,
                candidates: Vec::new(),
                elapsed_us: 0,
                cancelled: false,
                error: None,
            });
        }

        let handle = &*handle;
        let t0 = Instant::now();
        let entry_gen = handle.current_cancel_gen();
        let mut guard = match handle.engine.lock() {
            Ok(g) => g,
            Err(_) => {
                handle.sync_state(ResidentState::Failed);
                return error_response("engine mutex poisoned; recreate handle");
            }
        };
        let Some(cancel_flag) = handle.arm_cancel_flag(entry_gen) else {
            return cancelled_response(t0.elapsed().as_micros() as u64);
        };

        let budget_ms = ffi_req.budget_ms.clamp(10, 5000);
        let req = ConvertRequest {
            reading: ffi_req.reading,
            left_context: if ffi_req.private {
                String::new()
            } else {
                ffi_req.left_context
            },
            raw_ascii: ffi_req.raw_ascii,
            private: ffi_req.private,
            max_candidates: ffi_req.max_candidates.clamp(1, 64),
            budget_ms,
            allow_typos: ffi_req.allow_typos,
        };
        let deadline = Instant::now() + Duration::from_millis(budget_ms as u64);

        let result = if !guard.resident.is_disabled() {
            match guard.resident.get() {
                Ok(conv) => {
                    handle.sync_state(ResidentState::Loaded);
                    let neural_res =
                        conv.with_inference_limits(deadline, Arc::clone(&cancel_flag), |e| {
                            e.convert(&req)
                        });
                    if cancel_flag.load(Ordering::Acquire) {
                        return cancelled_response(t0.elapsed().as_micros() as u64);
                    }
                    match neural_res {
                        Ok(res) => res,
                        Err(_) => {
                            let rewriters = guard.resident.config().rewriters.clone();
                            guard.resident.lexical().convert_lexical(&req, &rewriters)
                        }
                    }
                }
                Err(_) => {
                    handle.sync_state(guard.resident.state());
                    let rewriters = guard.resident.config().rewriters.clone();
                    guard.resident.lexical().convert_lexical(&req, &rewriters)
                }
            }
        } else {
            let rewriters = guard.resident.config().rewriters.clone();
            guard.resident.lexical().convert_lexical(&req, &rewriters)
        };

        if cancel_flag.load(Ordering::Acquire) {
            return cancelled_response(t0.elapsed().as_micros() as u64);
        }

        serialize_response(FfiResponse {
            ok: true,
            candidates: result.candidates.into_iter().map(FfiCandidate::from).collect(),
            elapsed_us: t0.elapsed().as_micros() as u64,
            cancelled: false,
            error: None,
        })
    }));

    match res {
        Ok(ptr) => ptr,
        Err(_) => {
            if !handle.is_null() {
                (&*handle).sync_state(ResidentState::Failed);
            }
            error_response("internal panic in kaeru_engine_convert_json")
        }
    }
}

/// Predict completions for a prefix reading. See `include/kaeru_engine_ffi.h`.
///
/// # Safety
/// - `handle` must be a valid handle returned by `kaeru_engine_open` (or NULL).
/// - `req_json` must be a valid NUL-terminated UTF-8 JSON C string (or NULL).
#[no_mangle]
pub unsafe extern "C" fn kaeru_engine_predict_json(
    handle: *mut KaeruEngineHandle,
    req_json: *const c_char,
) -> *mut c_char {
    let res = catch_unwind(AssertUnwindSafe(|| {
        if handle.is_null() {
            return error_response("handle is NULL");
        }
        let raw = match cstr_to_str(req_json, "req_json") {
            Ok(s) => s,
            Err(e) => return error_response(e),
        };
        let ffi_req: FfiPredictRequest = match serde_json::from_str(raw) {
            Ok(r) => r,
            Err(e) => return error_response(format!("invalid predict JSON: {e}")),
        };
        if ffi_req.prefix_reading.is_empty() {
            return serialize_response(FfiResponse {
                ok: true,
                candidates: Vec::new(),
                elapsed_us: 0,
                cancelled: false,
                error: None,
            });
        }

        let handle = &*handle;
        let t0 = Instant::now();
        let entry_gen = handle.current_cancel_gen();
        let mut guard = match handle.engine.lock() {
            Ok(g) => g,
            Err(_) => {
                handle.sync_state(ResidentState::Failed);
                return error_response("engine mutex poisoned; recreate handle");
            }
        };
        let Some(cancel_flag) = handle.arm_cancel_flag(entry_gen) else {
            return cancelled_response(t0.elapsed().as_micros() as u64);
        };

        let budget_ms = ffi_req.budget_ms.clamp(10, 2000);
        let req = PredictRequest {
            prefix_reading: ffi_req.prefix_reading,
            left_context: if ffi_req.private {
                String::new()
            } else {
                ffi_req.left_context
            },
            private: ffi_req.private,
            limit: ffi_req.limit.clamp(1, 16),
            budget_ms,
        };
        let deadline = Instant::now() + Duration::from_millis(budget_ms as u64);

        // Only wake/invoke neural reranking when non-private left context is present;
        // pure prefix prediction uses the always-resident mmap VocabTrie in < 0.5 ms.
        let use_neural = !guard.resident.is_disabled()
            && !req.private
            && !req.left_context.is_empty();

        let result = if use_neural {
            match guard.resident.get() {
                Ok(conv) => {
                    handle.sync_state(ResidentState::Loaded);
                    let neural_res =
                        conv.with_inference_limits(deadline, Arc::clone(&cancel_flag), |e| {
                            e.predict(&req)
                        });
                    if cancel_flag.load(Ordering::Acquire) {
                        return cancelled_response(t0.elapsed().as_micros() as u64);
                    }
                    match neural_res {
                        Ok(res) => res,
                        Err(_) => guard.resident.lexical().predict(&req),
                    }
                }
                Err(_) => {
                    handle.sync_state(guard.resident.state());
                    guard.resident.lexical().predict(&req)
                }
            }
        } else {
            guard.resident.lexical().predict(&req)
        };

        if cancel_flag.load(Ordering::Acquire) {
            return cancelled_response(t0.elapsed().as_micros() as u64);
        }

        serialize_response(FfiResponse {
            ok: true,
            candidates: result.candidates.into_iter().map(FfiCandidate::from).collect(),
            elapsed_us: t0.elapsed().as_micros() as u64,
            cancelled: false,
            error: None,
        })
    }));

    match res {
        Ok(ptr) => ptr,
        Err(_) => {
            if !handle.is_null() {
                (&*handle).sync_state(ResidentState::Failed);
            }
            error_response("internal panic in kaeru_engine_predict_json")
        }
    }
}

/// Convert ASCII romaji keystrokes to hiragana. See `include/kaeru_engine_ffi.h`.
///
/// # Safety
/// - `ascii` must be NULL or a valid NUL-terminated UTF-8 C string.
#[no_mangle]
pub unsafe extern "C" fn kaeru_romaji_to_kana(
    ascii: *const c_char,
    flush_trailing_n: bool,
) -> *mut c_char {
    let res = catch_unwind(AssertUnwindSafe(|| {
        let Ok(input) = cstr_to_str(ascii, "ascii") else {
            return into_c_string(String::new());
        };
        let kana = kaeru_engine::romaji::roman_to_kana(input, flush_trailing_n);
        into_c_string(kana)
    }));
    res.unwrap_or_else(|_| into_c_string(String::new()))
}

/// Record an accepted conversion into in-memory personal learning history.
///
/// # Safety
/// - `handle` must be a valid handle returned by `kaeru_engine_open` (or NULL).
/// - `reading` and `surface` must be valid NUL-terminated UTF-8 C strings (or NULL).
#[no_mangle]
pub unsafe extern "C" fn kaeru_engine_commit(
    handle: *mut KaeruEngineHandle,
    reading: *const c_char,
    surface: *const c_char,
    is_private: bool,
) -> bool {
    let res = catch_unwind(AssertUnwindSafe(|| {
        if handle.is_null() || is_private {
            return false;
        }
        let Ok(r) = cstr_to_str(reading, "reading") else {
            return false;
        };
        let Ok(s) = cstr_to_str(surface, "surface") else {
            return false;
        };
        let r_trim = r.trim();
        let s_trim = s.trim();
        if r_trim.is_empty()
            || s_trim.is_empty()
            || kaeru_engine::personal::is_secret_like_string(r_trim)
            || kaeru_engine::personal::is_secret_like_string(s_trim)
        {
            return false;
        }

        let handle = &*handle;
        let Ok(mut guard) = handle.engine.lock() else {
            handle.sync_state(ResidentState::Failed);
            return false;
        };
        let norm_r = kaeru_engine::typo::normalize_hiragana(r_trim);
        if norm_r.is_empty() {
            return false;
        }
        let key = (norm_r.clone(), s_trim.to_string());
        if guard.commit_counts.len() >= MAX_IN_MEMORY_COMMITS
            && !guard.commit_counts.contains_key(&key)
        {
            guard.commit_counts.clear();
            guard.resident.lexical().personal_mut().clear_history();
        }
        let count = {
            let c = guard.commit_counts.entry(key).or_insert(0);
            *c = c.saturating_add(1);
            *c
        };
        let now_unix = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        guard
            .resident
            .lexical()
            .personal_mut()
            .apply_learned_word(&norm_r, s_trim, count, now_unix);
        true
    }));
    res.unwrap_or(false)
}

/// Non-blocking cooperative cancellation of any in-flight conversion/prediction.
///
/// # Safety
/// - `handle` must be NULL or a valid live handle returned by `kaeru_engine_open`.
#[no_mangle]
pub unsafe extern "C" fn kaeru_engine_cancel(handle: *const KaeruEngineHandle) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !handle.is_null() {
            (&*handle).signal_cancel();
        }
    }));
}

/// Cancel in-flight work and immediately unload neural weights + worker threads (`LOADED -> DORMANT`).
///
/// # Safety
/// - `handle` must be NULL or a valid live handle returned by `kaeru_engine_open`.
#[no_mangle]
pub unsafe extern "C" fn kaeru_engine_unload(handle: *mut KaeruEngineHandle) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if handle.is_null() {
            return;
        }
        let handle = &*handle;
        handle.signal_cancel();
        match handle.engine.lock() {
            Ok(mut guard) => {
                guard.resident.unload();
                handle.sync_state(guard.resident.state());
            }
            Err(poisoned) => {
                // Recover poisoned lock solely to release neural weights back to the OS,
                // while keeping cached_state pinned to FAILED.
                let mut guard = poisoned.into_inner();
                guard.resident.unload();
                handle.sync_state(ResidentState::Failed);
            }
        }
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            extern "C" {
                fn malloc_zone_pressure_relief(zone: *mut std::ffi::c_void, goal: usize) -> usize;
            }
            // Prompt Darwin libmalloc to return freed weight pages to the kernel immediately
            // so iOS Keyboard Extension physical footprint drops right after didReceiveMemoryWarning.
            malloc_zone_pressure_relief(ptr::null_mut(), 0);
        }
        #[cfg(all(target_os = "linux", target_env = "gnu"))]
        {
            extern "C" {
                fn malloc_trim(pad: usize) -> std::ffi::c_int;
            }
            // Prompt glibc malloc to release freed neural weight pages back to the OS immediately.
            malloc_trim(0);
        }
    }));
}

/// Toggle neural inference live without recreating the handle.
///
/// # Safety
/// - `handle` must be NULL or a valid live handle returned by `kaeru_engine_open`.
#[no_mangle]
pub unsafe extern "C" fn kaeru_engine_set_disabled(handle: *mut KaeruEngineHandle, disabled: bool) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if handle.is_null() {
            return;
        }
        let handle = &*handle;
        if disabled {
            handle.signal_cancel();
        }
        if let Ok(mut guard) = handle.engine.lock() {
            guard.resident.set_disabled(disabled);
            handle.sync_state(guard.resident.state());
        }
    }));
}

/// Update worker thread count (`0` = auto, `1..=4`) live without reloading model weights.
///
/// # Safety
/// - `handle` must be NULL or a valid live handle returned by `kaeru_engine_open`.
#[no_mangle]
pub unsafe extern "C" fn kaeru_engine_set_cpu_threads(
    handle: *mut KaeruEngineHandle,
    cpu_threads: u32,
) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if handle.is_null() {
            return;
        }
        let handle = &*handle;
        if let Ok(mut guard) = handle.engine.lock() {
            let effective_threads = if guard.low_memory && cpu_threads == 0 {
                1
            } else {
                cpu_threads as usize
            };
            guard.resident.set_cpu_threads(effective_threads);
        }
    }));
}

/// Inspect current lifecycle state (`KAERU_STATE_*`) without blocking on inference.
///
/// # Safety
/// - `handle` must be NULL or a valid live handle returned by `kaeru_engine_open`.
#[no_mangle]
pub unsafe extern "C" fn kaeru_engine_state(handle: *const KaeruEngineHandle) -> u8 {
    let res = catch_unwind(AssertUnwindSafe(|| {
        if handle.is_null() {
            return KAERU_STATE_DISABLED;
        }
        (&*handle).cached_state.load(Ordering::Acquire)
    }));
    res.unwrap_or(KAERU_STATE_FAILED)
}

/// Destroy the handle, cancelling in-flight work and releasing all resources.
///
/// # Safety
/// - `handle` must be NULL or a handle previously returned by `kaeru_engine_open` and not yet freed.
/// - No other thread may concurrently call functions on `handle` once destroy begins.
#[no_mangle]
pub unsafe extern "C" fn kaeru_engine_destroy(handle: *mut KaeruEngineHandle) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if handle.is_null() {
            return;
        }
        let boxed = Box::from_raw(handle);
        boxed.signal_cancel();
        // Acquire engine lock briefly before dropping so any clean shutdown finishes deterministically.
        drop(boxed.engine.lock());
        drop(boxed);
    }));
}

/// Release any UTF-8 string returned by `kaeru_*` functions (NULL-safe).
///
/// # Safety
/// - `ptr` must be NULL or a pointer previously returned by `kaeru_*` and not yet freed.
#[no_mangle]
pub unsafe extern "C" fn kaeru_string_free(ptr: *mut c_char) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if !ptr.is_null() {
            drop(CString::from_raw(ptr));
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicUsize;

    fn write_minimal_lexicons(dir: &Path) {
        // Minimal valid KRUKLX01 (0 single, 0 multi, 0 pool)
        let mut kanji = b"KRUKLX01".to_vec();
        kanji.resize(24, 0);
        std::fs::write(dir.join("kanji_readings.klex"), &kanji).unwrap();

        // Minimal valid KRUVOC01 with 1 reading "きょう" -> "今日" (cost 3000, noun=1)
        // Layout: magic(8) + hdr(16) + nodes(4*16) + edges(3*8) + entries(1*12) + pool("今日"=6B)
        let surface = "今日".as_bytes();
        let chars: Vec<char> = "きょう".chars().collect();
        let num_nodes = (chars.len() + 1) as u32;
        let num_edges = chars.len() as u32;
        let num_entries = 1u32;
        let pool_len = surface.len() as u32;

        let mut vocab = Vec::new();
        vocab.extend_from_slice(b"KRUVOC01");
        vocab.extend_from_slice(&num_nodes.to_le_bytes());
        vocab.extend_from_slice(&num_edges.to_le_bytes());
        vocab.extend_from_slice(&num_entries.to_le_bytes());
        vocab.extend_from_slice(&pool_len.to_le_bytes());
        // Nodes: 0 -> edge 0..1; 1 -> edge 1..2; 2 -> edge 2..3; 3 -> entry 0..1
        for i in 0..chars.len() {
            vocab.extend_from_slice(&(i as u32).to_le_bytes()); // edge_start
            vocab.extend_from_slice(&1u16.to_le_bytes()); // edge_count
            vocab.extend_from_slice(&0u16.to_le_bytes()); // entry_count
            vocab.extend_from_slice(&0u32.to_le_bytes()); // entry_start
            vocab.extend_from_slice(&3000i32.to_le_bytes()); // best_cost
        }
        // Terminal node 3
        vocab.extend_from_slice(&(chars.len() as u32).to_le_bytes());
        vocab.extend_from_slice(&0u16.to_le_bytes());
        vocab.extend_from_slice(&1u16.to_le_bytes());
        vocab.extend_from_slice(&0u32.to_le_bytes());
        vocab.extend_from_slice(&3000i32.to_le_bytes());
        // Edges
        for (i, ch) in chars.iter().enumerate() {
            vocab.extend_from_slice(&(*ch as u32).to_le_bytes());
            vocab.extend_from_slice(&((i + 1) as u32).to_le_bytes());
        }
        // Entry
        vocab.extend_from_slice(&0u32.to_le_bytes()); // surf_off
        vocab.extend_from_slice(&(surface.len() as u16).to_le_bytes()); // surf_len
        vocab.extend_from_slice(&3000i16.to_le_bytes()); // cost
        vocab.push(1u8); // pos_cat: noun
        vocab.push(0u8); // flags
        vocab.extend_from_slice(&0u16.to_le_bytes()); // pad
        // Pool
        vocab.extend_from_slice(surface);

        std::fs::write(dir.join("vocab_trie.klex"), &vocab).unwrap();
    }

    fn unique_tmp_dir(tag: &str) -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "kaeru-ffi-test-{tag}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    unsafe fn take_c_string(ptr: *mut c_char) -> String {
        assert!(!ptr.is_null(), "expected non-NULL C string");
        let s = CStr::from_ptr(ptr).to_string_lossy().into_owned();
        kaeru_string_free(ptr);
        s
    }

    #[test]
    fn null_and_invalid_inputs_never_panic_or_crash() {
        unsafe {
            let mut err: *mut c_char = ptr::null_mut();
            let h = kaeru_engine_open(ptr::null(), ptr::null(), 0, true, &mut err);
            assert!(h.is_null());
            let err_str = take_c_string(err);
            assert!(err_str.contains("lexicon_dir"), "unexpected err: {err_str}");

            let conv_null = take_c_string(kaeru_engine_convert_json(ptr::null_mut(), ptr::null()));
            let v: serde_json::Value = serde_json::from_str(&conv_null).unwrap();
            assert_eq!(v["ok"], false);

            let pred_null = take_c_string(kaeru_engine_predict_json(ptr::null_mut(), ptr::null()));
            let v: serde_json::Value = serde_json::from_str(&pred_null).unwrap();
            assert_eq!(v["ok"], false);

            assert!(!kaeru_engine_commit(ptr::null_mut(), ptr::null(), ptr::null(), false));
            kaeru_engine_cancel(ptr::null());
            kaeru_engine_unload(ptr::null_mut());
            kaeru_engine_set_disabled(ptr::null_mut(), true);
            kaeru_engine_set_cpu_threads(ptr::null_mut(), 2);
            assert_eq!(kaeru_engine_state(ptr::null()), KAERU_STATE_DISABLED);
            kaeru_engine_destroy(ptr::null_mut());
            kaeru_string_free(ptr::null_mut());

            let romaji_null = take_c_string(kaeru_romaji_to_kana(ptr::null(), true));
            assert_eq!(romaji_null, "");
        }
    }

    #[test]
    fn romaji_helper_converts_ascii_and_flushes_trailing_n() {
        unsafe {
            let raw = CString::new("nihon").unwrap();
            assert_eq!(take_c_string(kaeru_romaji_to_kana(raw.as_ptr(), false)), "にほn");
            assert_eq!(take_c_string(kaeru_romaji_to_kana(raw.as_ptr(), true)), "にほん");
        }
    }

    #[test]
    fn lexical_only_handle_converts_predicts_and_isolates_private_commits() {
        let dir = unique_tmp_dir("lexical");
        write_minimal_lexicons(&dir);
        let dir_c = CString::new(dir.to_string_lossy().as_ref()).unwrap();

        unsafe {
            let mut err: *mut c_char = ptr::null_mut();
            let handle = kaeru_engine_open(dir_c.as_ptr(), ptr::null(), 0, true, &mut err);
            assert!(!handle.is_null(), "open failed: {:?}", err);
            assert!(err.is_null());
            assert_eq!(kaeru_engine_state(handle), KAERU_STATE_DISABLED);

            // Convert "きょう" -> includes "今日"
            let req = CString::new(r#"{"reading":"きょう","max_candidates":5}"#).unwrap();
            let resp_raw = take_c_string(kaeru_engine_convert_json(handle, req.as_ptr()));
            let resp: serde_json::Value = serde_json::from_str(&resp_raw).unwrap();
            assert_eq!(resp["ok"], true);
            assert_eq!(resp["cancelled"], false);
            let cands = resp["candidates"].as_array().unwrap();
            assert!(
                cands.iter().any(|c| c["text"] == "今日"),
                "expected 今日 in {resp_raw}"
            );

            // Bad JSON returns ok=false with readable error
            let bad = CString::new("{broken json").unwrap();
            let bad_raw = take_c_string(kaeru_engine_convert_json(handle, bad.as_ptr()));
            let bad_v: serde_json::Value = serde_json::from_str(&bad_raw).unwrap();
            assert_eq!(bad_v["ok"], false);
            assert!(bad_v["error"].as_str().unwrap().contains("invalid convert JSON"));

            // Private commit is ignored; non-private commit is learned and surfaces in predict
            let r_c = CString::new("かえる").unwrap();
            let s_priv = CString::new("秘密変換").unwrap();
            let s_pub = CString::new("蛙変換").unwrap();
            assert!(!kaeru_engine_commit(handle, r_c.as_ptr(), s_priv.as_ptr(), true));
            assert!(kaeru_engine_commit(handle, r_c.as_ptr(), s_pub.as_ptr(), false));

            // Secret-like token is never learned
            let s_sec = CString::new("sk-live-secret12345").unwrap();
            assert!(!kaeru_engine_commit(handle, r_c.as_ptr(), s_sec.as_ptr(), false));

            let pred_req = CString::new(r#"{"prefix_reading":"かえ","limit":6}"#).unwrap();
            let pred_raw = take_c_string(kaeru_engine_predict_json(handle, pred_req.as_ptr()));
            let pred_v: serde_json::Value = serde_json::from_str(&pred_raw).unwrap();
            assert_eq!(pred_v["ok"], true);
            let p_cands = pred_v["candidates"].as_array().unwrap();
            assert!(p_cands.iter().any(|c| c["text"] == "蛙変換"), "got {pred_raw}");
            assert!(!p_cands.iter().any(|c| c["text"] == "秘密変換"), "got {pred_raw}");

            // Private prediction hides personal history
            let priv_pred_req =
                CString::new(r#"{"prefix_reading":"かえ","private":true,"limit":6}"#).unwrap();
            let priv_raw = take_c_string(kaeru_engine_predict_json(handle, priv_pred_req.as_ptr()));
            let priv_v: serde_json::Value = serde_json::from_str(&priv_raw).unwrap();
            assert!(!priv_v["candidates"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["text"] == "蛙変換"));

            kaeru_engine_destroy(handle);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_while_queued_on_engine_lock_returns_cancelled_true() {
        let dir = unique_tmp_dir("cancel_queued");
        write_minimal_lexicons(&dir);
        let dir_c = CString::new(dir.to_string_lossy().as_ref()).unwrap();

        unsafe {
            let mut err: *mut c_char = ptr::null_mut();
            let handle = kaeru_engine_open(dir_c.as_ptr(), ptr::null(), 0, true, &mut err);
            assert!(!handle.is_null());

            // Hold engine mutex on main thread while a worker thread enters convert_json;
            // invoking kaeru_engine_cancel before releasing the lock MUST cause the queued
            // request to observe the generation bump and return cancelled=true.
            let guard = (&*handle).engine.lock().unwrap();
            let handle_addr = handle as usize;
            let (tx, rx) = std::sync::mpsc::channel();
            let worker = std::thread::spawn(move || {
                let req = CString::new(r#"{"reading":"きょう","max_candidates":4}"#).unwrap();
                tx.send(()).unwrap();
                take_c_string(kaeru_engine_convert_json(
                    handle_addr as *mut KaeruEngineHandle,
                    req.as_ptr(),
                ))
            });
            rx.recv().unwrap();
            // Give the worker thread a brief window to snapshot entry_gen and block on engine.lock().
            std::thread::sleep(Duration::from_millis(15));
            kaeru_engine_cancel(handle);
            drop(guard);

            let resp_raw = worker.join().unwrap();
            let resp: serde_json::Value = serde_json::from_str(&resp_raw).unwrap();
            assert_eq!(resp["ok"], true);
            assert_eq!(
                resp["cancelled"], true,
                "expected cancelled=true when cancelled before lock acquisition, got {resp_raw}"
            );

            // Next request after cancellation succeeds normally.
            let req = CString::new(r#"{"reading":"きょう","max_candidates":8}"#).unwrap();
            let next_raw = take_c_string(kaeru_engine_convert_json(handle, req.as_ptr()));
            let next_v: serde_json::Value = serde_json::from_str(&next_raw).unwrap();
            assert_eq!(next_v["ok"], true);
            assert_eq!(next_v["cancelled"], false);
            assert!(next_v["candidates"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["text"] == "今日"));

            kaeru_engine_destroy(handle);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lifecycle_invalid_model_dir_low_memory_threads_and_commit_normalization() {
        let dir = unique_tmp_dir("lifecycle");
        write_minimal_lexicons(&dir);
        let dir_c = CString::new(dir.to_string_lossy().as_ref()).unwrap();

        unsafe {
            // Invalid model_dir fails cleanly via out_error
            let bad_model = CString::new(dir.join("missing_model").to_string_lossy().as_ref()).unwrap();
            let mut err: *mut c_char = ptr::null_mut();
            let fail_h = kaeru_engine_open(dir_c.as_ptr(), bad_model.as_ptr(), 0, true, &mut err);
            assert!(fail_h.is_null());
            let err_msg = take_c_string(err);
            assert!(
                err_msg.contains("explorer.k3"),
                "expected actionable explorer.k3 error, got: {err_msg}"
            );

            // Valid headers with truncated body: low_memory=true starts DORMANT; unload/disable transitions work
            let stub_model_dir = dir.join("stub_model");
            std::fs::create_dir_all(&stub_model_dir).unwrap();
            std::fs::write(stub_model_dir.join("explorer.k3"), b"KRUPH3SL").unwrap();
            std::fs::write(stub_model_dir.join("charlm.kclm"), b"KRCLM001").unwrap();
            let stub_c = CString::new(stub_model_dir.to_string_lossy().as_ref()).unwrap();

            let mut err2: *mut c_char = ptr::null_mut();
            let h = kaeru_engine_open(dir_c.as_ptr(), stub_c.as_ptr(), 0, true, &mut err2);
            assert!(!h.is_null(), "dormant open with valid magic should succeed");
            assert_eq!(kaeru_engine_state(h), KAERU_STATE_DORMANT);

            // low_memory=true keeps cpu_threads=0 resolved to 1 even after set_cpu_threads(0)
            kaeru_engine_set_cpu_threads(h, 4);
            assert_eq!((&*h).engine.lock().unwrap().resident.config().cpu_threads, 4);
            kaeru_engine_set_cpu_threads(h, 0);
            assert_eq!((&*h).engine.lock().unwrap().resident.config().cpu_threads, 1);

            // Disable -> DISABLED; re-enable -> DORMANT; unload on DORMANT stays DORMANT
            kaeru_engine_set_disabled(h, true);
            assert_eq!(kaeru_engine_state(h), KAERU_STATE_DISABLED);
            kaeru_engine_set_disabled(h, false);
            assert_eq!(kaeru_engine_state(h), KAERU_STATE_DORMANT);
            kaeru_engine_unload(h);
            assert_eq!(kaeru_engine_state(h), KAERU_STATE_DORMANT);

            // Converting against truncated stub weights transitions DORMANT -> FAILED and falls back lexically
            let req = CString::new(r#"{"reading":"きょう","max_candidates":8}"#).unwrap();
            let resp_raw = take_c_string(kaeru_engine_convert_json(h, req.as_ptr()));
            let resp_v: serde_json::Value = serde_json::from_str(&resp_raw).unwrap();
            assert_eq!(resp_v["ok"], true);
            assert_eq!(kaeru_engine_state(h), KAERU_STATE_FAILED);
            assert!(resp_v["candidates"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["text"] == "今日"));

            // Commit normalizes katakana/hiragana into the same counter bucket
            let r_hira = CString::new("かえる").unwrap();
            let r_kata = CString::new("カエル").unwrap();
            let surf = CString::new("蛙").unwrap();
            assert!(kaeru_engine_commit(h, r_hira.as_ptr(), surf.as_ptr(), false));
            assert!(kaeru_engine_commit(h, r_kata.as_ptr(), surf.as_ptr(), false));
            {
                let g = (&*h).engine.lock().unwrap();
                assert_eq!(
                    g.commit_counts.get(&("かえる".to_string(), "蛙".to_string())),
                    Some(&2)
                );
            }

            kaeru_engine_destroy(h);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn live_neural_low_memory_lifecycle_cancel_and_unload() {
        let Ok(model_dir) = std::env::var("KAERU_NEURAL_MODEL_DIR") else {
            return;
        };
        let Ok(lex_dir) = std::env::var("KAERU_NEURAL_LEXICON_DIR") else {
            return;
        };

        let lex_c = CString::new(lex_dir).unwrap();
        let mod_c = CString::new(model_dir).unwrap();

        unsafe {
            let mut err: *mut c_char = ptr::null_mut();
            // low_memory = true starts in DORMANT (lazy load)
            let handle = kaeru_engine_open(lex_c.as_ptr(), mod_c.as_ptr(), 0, true, &mut err);
            assert!(
                !handle.is_null(),
                "live open failed: {}",
                if err.is_null() {
                    String::new()
                } else {
                    take_c_string(err)
                }
            );
            assert_eq!(kaeru_engine_state(handle), KAERU_STATE_DORMANT);

            // First convert transitions DORMANT -> LOADED and produces accurate Japanese
            let req = CString::new(
                r#"{"reading":"きょうはいいてんき","max_candidates":6,"budget_ms":1000}"#,
            )
            .unwrap();
            let resp_raw = take_c_string(kaeru_engine_convert_json(handle, req.as_ptr()));
            let resp: serde_json::Value = serde_json::from_str(&resp_raw).unwrap();
            assert_eq!(resp["ok"], true);
            assert_eq!(resp["cancelled"], false);
            assert_eq!(kaeru_engine_state(handle), KAERU_STATE_LOADED);
            assert_eq!(
                resp["candidates"][0]["text"].as_str(),
                Some("今日はいい天気"),
                "unexpected top-1: {resp_raw}"
            );

            // Concurrent cancellation aborts long reading promptly
            let long_req = CString::new(
                r#"{"reading":"あしたのかいぎのしりょうをじゅんびしておねがいします","max_candidates":6,"budget_ms":2000}"#,
            )
            .unwrap();
            let handle_addr = handle as usize;
            let cancel_thread = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(5));
                kaeru_engine_cancel(handle_addr as *const KaeruEngineHandle);
            });
            let cancel_raw = take_c_string(kaeru_engine_convert_json(handle, long_req.as_ptr()));
            cancel_thread.join().unwrap();
            let cancel_v: serde_json::Value = serde_json::from_str(&cancel_raw).unwrap();
            assert_eq!(cancel_v["ok"], true);
            // Fast machines might finish before 5ms sleep; either clean cancel or valid completion is safe,
            // and the subsequent call MUST recover cleanly!
            let recover_raw = take_c_string(kaeru_engine_convert_json(handle, req.as_ptr()));
            let recover_v: serde_json::Value = serde_json::from_str(&recover_raw).unwrap();
            assert_eq!(recover_v["ok"], true);
            assert_eq!(recover_v["cancelled"], false);
            assert_eq!(recover_v["candidates"][0]["text"].as_str(), Some("今日はいい天気"));

            // Unload drops weights (LOADED -> DORMANT) and reloads cleanly on next convert
            kaeru_engine_unload(handle);
            assert_eq!(kaeru_engine_state(handle), KAERU_STATE_DORMANT);
            let reload_raw = take_c_string(kaeru_engine_convert_json(handle, req.as_ptr()));
            let reload_v: serde_json::Value = serde_json::from_str(&reload_raw).unwrap();
            assert_eq!(reload_v["ok"], true);
            assert_eq!(kaeru_engine_state(handle), KAERU_STATE_LOADED);
            assert_eq!(reload_v["candidates"][0]["text"].as_str(), Some("今日はいい天気"));

            // Disable -> lexical fallback; re-enable -> DORMANT
            kaeru_engine_set_disabled(handle, true);
            assert_eq!(kaeru_engine_state(handle), KAERU_STATE_DISABLED);
            kaeru_engine_set_disabled(handle, false);
            assert_eq!(kaeru_engine_state(handle), KAERU_STATE_DORMANT);

            kaeru_engine_destroy(handle);
        }
    }
}
