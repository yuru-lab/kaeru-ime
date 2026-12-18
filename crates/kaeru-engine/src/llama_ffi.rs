//! Direct dynamic (`dlopen`) Rust FFI to `libllama.so` (llama.cpp, MIT license), at the
//! tag in `crates/kaeru-engine/llama-cpp-tag`: the structs below mirror that tag's `llama.h`.
//!
//! Zero subprocess IPC overhead, persistent KV-cache prefix reuse (`seq_id = 0`),
//! batched multi-beam stepping, and direct top-K logit access for Reading-Cursor
//! Synchronized Beam Search & Neural-Guided Lattice Scoring.
use crate::release_metrics;
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug)]
pub(crate) struct DraftConfidence {
    pub mean_logp: f32,
    pub change_logp: Option<f32>,
}

pub(crate) struct DraftOutput {
    pub text: String,
    pub confidence: DraftConfidence,
    // Byte position in the completed surface, alternative token and logit gap.
    pub alternatives: Vec<(usize, i32, f32)>,
}

static ACTIVE_LLAMA_RUNTIMES: AtomicUsize = AtomicUsize::new(0);

/// The llama.cpp tag this FFI mirrors; CI and release builds read the same file.
pub fn llama_cpp_tag() -> &'static str {
    include_str!("../llama-cpp-tag").trim()
}

/// Present only in llama.cpp v1.0.0 and later: it came with the `llama_context_params`
/// layout mirrored below (`defrag_thold` removed, `moe_cache_cpu_share` added). An older
/// libllama would read that struct at the wrong offsets, so it is refused at load.
const LAYOUT_MARKER_SYMBOL: &[u8] = b"llama_set_ctx_state_src\0";

#[repr(C)]
#[derive(Clone, Copy)]
pub union LlamaKvOverrideVal {
    pub val_i64: i64,
    pub val_f64: f64,
    pub val_bool: bool,
    pub val_str: [c_char; 128],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LlamaModelKvOverride {
    pub tag: i32, // 0=INT, 1=FLOAT, 2=BOOL, 3=STR
    pub key: [c_char; 128],
    pub val: LlamaKvOverrideVal,
}

impl Default for LlamaModelKvOverride {
    fn default() -> Self {
        Self {
            tag: 0,
            key: [0; 128],
            val: LlamaKvOverrideVal { val_i64: 0 },
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LlamaModelParams {
    pub devices: *mut c_void,
    pub tensor_buft_overrides: *const c_void,
    pub n_gpu_layers: i32,
    pub split_mode: i32,
    pub load_mode: i32,
    pub lazy_mode: i32,
    pub main_gpu: i32,
    pub tensor_split: *const f32,
    pub progress_callback: Option<extern "C" fn(f32, *mut c_void) -> bool>,
    pub progress_callback_user_data: *mut c_void,
    pub kv_overrides: *const LlamaModelKvOverride,
    pub vocab_only: bool,
    pub check_tensors: bool,
    pub use_extra_bufts: bool,
    pub no_host: bool,
    pub no_alloc: bool,
    pub load_mtp: bool,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LlamaContextParams {
    pub n_ctx: u32,
    pub n_batch: u32,
    pub n_ubatch: u32,
    pub n_seq_max: u32,
    pub n_rs_seq: u32,
    pub n_outputs_max: u32,
    pub n_outputs_max_per_seq: u32,
    pub n_threads: i32,
    pub n_threads_batch: i32,
    pub ctx_type: i32,
    pub rope_scaling_type: i32,
    pub pooling_type: i32,
    pub attention_type: i32,
    pub flash_attn_type: i32,
    pub rope_freq_base: f32,
    pub rope_freq_scale: f32,
    pub yarn_ext_factor: f32,
    pub yarn_attn_factor: f32,
    pub yarn_beta_fast: f32,
    pub yarn_beta_slow: f32,
    pub yarn_orig_ctx: u32,
    pub cb_eval: *const c_void,
    pub cb_eval_user_data: *mut c_void,
    pub type_k: i32,
    pub type_v: i32,
    pub moe_cache_size: usize,
    pub moe_cache_cpu_share: f32,
    pub abort_callback: Option<extern "C" fn(*mut c_void) -> bool>,
    pub abort_callback_data: *mut c_void,
    pub embeddings: bool,
    pub offload_kqv: bool,
    pub no_perf: bool,
    pub op_offload: bool,
    pub swa_full: bool,
    pub kv_unified: bool,
    pub samplers: *mut c_void,
    pub n_samplers: usize,
    pub ctx_other: *mut c_void,
}

// `sizeof(struct llama_context_params)` in llama.cpp v1.2.0 on 64-bit targets.
#[cfg(target_pointer_width = "64")]
const _: () = assert!(std::mem::size_of::<LlamaContextParams>() == 176);

type FnBackendInit = unsafe extern "C" fn();
type FnBackendFree = unsafe extern "C" fn();
type FnLogSet = unsafe extern "C" fn(Option<extern "C" fn(i32, *const c_char, *mut c_void)>, *mut c_void);
type FnModelDefaultParams = unsafe extern "C" fn() -> LlamaModelParams;
type FnContextDefaultParams = unsafe extern "C" fn() -> LlamaContextParams;
type FnModelLoadFromFile =
    unsafe extern "C" fn(*const c_char, LlamaModelParams) -> *mut c_void;
type FnModelFree = unsafe extern "C" fn(*mut c_void);
type FnModelGetVocab = unsafe extern "C" fn(*const c_void) -> *const c_void;
type FnInitFromModel = unsafe extern "C" fn(*mut c_void, LlamaContextParams) -> *mut c_void;
type FnFree = unsafe extern "C" fn(*mut c_void);
type FnGetMemory = unsafe extern "C" fn(*const c_void) -> *mut c_void;
type FnMemoryClear = unsafe extern "C" fn(*mut c_void, bool);
type FnMemorySeqRm = unsafe extern "C" fn(*mut c_void, i32, i32, i32) -> bool;
type FnMemorySeqCp = unsafe extern "C" fn(*mut c_void, i32, i32, i32, i32);
type FnMemorySeqKeep = unsafe extern "C" fn(*mut c_void, i32);
type FnVocabNTokens = unsafe extern "C" fn(*const c_void) -> i32;
type FnVocabIsEog = unsafe extern "C" fn(*const c_void, i32) -> bool;
type FnVocabToken = unsafe extern "C" fn(*const c_void) -> i32;
type FnVocabGetAddBos = unsafe extern "C" fn(*const c_void) -> bool;
type FnTokenize =
    unsafe extern "C" fn(*const c_void, *const c_char, i32, *mut i32, i32, bool, bool) -> i32;
type FnTokenToPiece =
    unsafe extern "C" fn(*const c_void, i32, *mut c_char, i32, i32, bool) -> i32;
type FnBatchExtInit = unsafe extern "C" fn(*mut c_void) -> *mut c_void;
type FnBatchExtFree = unsafe extern "C" fn(*mut c_void);
type FnBatchExtClear = unsafe extern "C" fn(*mut c_void);
type FnBatchExtAddToken = unsafe extern "C" fn(*mut c_void, i32, i32) -> i32;
type FnBatchExtSetPos = unsafe extern "C" fn(*mut c_void, i32, *const i32) -> bool;
type FnBatchExtSetOutputLogits = unsafe extern "C" fn(*mut c_void, i32, bool) -> bool;
type FnProcess = unsafe extern "C" fn(*mut c_void, i32, *mut c_void) -> i32;
type FnGetLogitsIth = unsafe extern "C" fn(*mut c_void, i32) -> *const f32;

const LLAMA_PROCESS_TYPE_DECODE: i32 = 1;

extern "C" fn silent_log(_level: i32, _text: *const c_char, _user_data: *mut c_void) {}

#[derive(Clone)]
pub(crate) struct InferenceLimits {
    pub deadline: Instant,
    pub cancel: Arc<AtomicBool>,
}

impl InferenceLimits {
    fn stopped(&self) -> bool {
        self.cancel.load(Ordering::Relaxed) || Instant::now() >= self.deadline
    }
}

#[derive(Default)]
struct AbortState {
    deadline: Option<Instant>,
    job: Option<InferenceLimits>,
}

extern "C" fn abort_cb(user_data: *mut c_void) -> bool {
    if user_data.is_null() {
        return false;
    }
    let state = unsafe { &*(user_data as *const AbortState) };
    // set_deadline already clamps the step to the job deadline.
    let job = state.job.as_ref();
    job.is_some_and(|j| j.cancel.load(Ordering::Relaxed))
        || state
            .deadline
            .or_else(|| job.map(|j| j.deadline))
            .is_some_and(|end| Instant::now() >= end)
}

/// Resolved library symbols, before model loading and context allocation.
// The library stays loaded for the process lifetime. Reuse its function table on wake.
#[derive(Clone)]
pub struct LlamaApi {
    backend_init: FnBackendInit,
    backend_free: FnBackendFree,
    log_set: FnLogSet,
    model_default_params: FnModelDefaultParams,
    context_default_params: FnContextDefaultParams,
    model_load_from_file: FnModelLoadFromFile,
    model_free: FnModelFree,
    model_get_vocab: FnModelGetVocab,
    init_from_model: FnInitFromModel,
    free: FnFree,
    get_memory: FnGetMemory,
    memory_clear: FnMemoryClear,
    memory_seq_rm: FnMemorySeqRm,
    memory_seq_cp: FnMemorySeqCp,
    memory_seq_keep: FnMemorySeqKeep,
    vocab_n_tokens: FnVocabNTokens,
    vocab_is_eog: FnVocabIsEog,
    vocab_bos: Option<FnVocabToken>,
    vocab_eos: Option<FnVocabToken>,
    vocab_get_add_bos: Option<FnVocabGetAddBos>,
    tokenize: FnTokenize,
    token_to_piece: FnTokenToPiece,
    batch_ext_init: FnBatchExtInit,
    batch_ext_free: FnBatchExtFree,
    batch_ext_clear: FnBatchExtClear,
    batch_ext_add_token: FnBatchExtAddToken,
    batch_ext_set_pos: FnBatchExtSetPos,
    batch_ext_set_output_logits: FnBatchExtSetOutputLogits,
    set_n_threads: unsafe extern "C" fn(*mut c_void, i32, i32),
    process: FnProcess,
    get_logits_ith: FnGetLogitsIth,
}

#[cfg(unix)]
unsafe fn llama_dlopen(dylib_path: &Path) -> Result<*mut c_void, String> {
    let cpath = CString::new(dylib_path.to_string_lossy().as_bytes())
        .map_err(|_| "invalid dylib path")?;
    let handle = libc::dlopen(cpath.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL);
    if handle.is_null() {
        let p = libc::dlerror();
        let err = if p.is_null() {
            "unknown dlopen error".to_string()
        } else {
            CStr::from_ptr(p).to_string_lossy().into_owned()
        };
        return Err(format!("dlopen {} failed: {err}", dylib_path.display()));
    }
    Ok(handle)
}

#[cfg(unix)]
unsafe fn llama_dlsym(handle: *mut c_void, name: &CStr) -> *mut c_void {
    libc::dlsym(handle, name.as_ptr())
}

#[cfg(windows)]
extern "system" {
    fn LoadLibraryExW(
        lp_lib_file_name: *const u16,
        h_file: *mut c_void,
        dw_flags: u32,
    ) -> *mut c_void;
    fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const c_char) -> *mut c_void;
}

#[cfg(windows)]
unsafe fn llama_dlopen(dylib_path: &Path) -> Result<*mut c_void, String> {
    use std::os::windows::ffi::OsStrExt;
    const LOAD_WITH_ALTERED_SEARCH_PATH: u32 = 0x0000_0008;
    // Resolve to an absolute path (without verbatim `\\?\`) so `LOAD_WITH_ALTERED_SEARCH_PATH`
    // reliably locates sibling `ggml.dll` / `ggml-base.dll` / `ggml-cpu.dll` in the same folder.
    let abs = if dylib_path.is_absolute() {
        dylib_path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(dylib_path))
            .unwrap_or_else(|_| dylib_path.to_path_buf())
    };
    let clean = std::fs::canonicalize(&abs).unwrap_or(abs);
    let clean_str = clean.to_string_lossy();
    let stripped = clean_str.strip_prefix(r"\\?\").unwrap_or(&clean_str);
    let wide: Vec<u16> = std::ffi::OsStr::new(stripped)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let handle = LoadLibraryExW(
        wide.as_ptr(),
        std::ptr::null_mut(),
        LOAD_WITH_ALTERED_SEARCH_PATH,
    );
    if handle.is_null() {
        return Err(format!("LoadLibraryExW {} failed", dylib_path.display()));
    }
    Ok(handle)
}

#[cfg(windows)]
unsafe fn llama_dlsym(handle: *mut c_void, name: &CStr) -> *mut c_void {
    GetProcAddress(handle, name.as_ptr())
}

#[cfg(not(any(unix, windows)))]
unsafe fn llama_dlopen(dylib_path: &Path) -> Result<*mut c_void, String> {
    Err(format!(
        "dynamic loading {} is not supported on this platform",
        dylib_path.display()
    ))
}

#[cfg(not(any(unix, windows)))]
unsafe fn llama_dlsym(_handle: *mut c_void, _name: &CStr) -> *mut c_void {
    std::ptr::null_mut()
}

unsafe fn load_sym<T: Copy>(handle: *mut c_void, name: &[u8]) -> Result<T, String> {
    let cstr = CStr::from_bytes_with_nul(name).map_err(|_| "bad symbol name".to_string())?;
    let ptr = llama_dlsym(handle, cstr);
    if ptr.is_null() {
        return Err(format!("missing libllama symbol: {}", cstr.to_string_lossy()));
    }
    Ok(std::mem::transmute_copy(&ptr))
}

unsafe fn load_sym_opt<T: Copy>(handle: *mut c_void, name: &[u8]) -> Option<T> {
    let cstr = CStr::from_bytes_with_nul(name).ok()?;
    let ptr = llama_dlsym(handle, cstr);
    if ptr.is_null() {
        return None;
    }
    Some(std::mem::transmute_copy(&ptr))
}

impl LlamaApi {
    pub fn load(dylib_path: &Path) -> Result<Self, String> {
        let handle = unsafe { llama_dlopen(dylib_path)? };
        Self::load_symbols(handle).map_err(|missing| {
            format!(
                "incompatible libllama at {}: {missing}; Kaeru expects llama.cpp {tag}. \
                 A libllama from another llama.cpp version lacks symbols or lays out \
                 llama_context_params differently. Rebuild llama.cpp at {tag} \
                 (crates/kaeru-engine/llama-cpp-tag) or reinstall Kaeru IME.",
                dylib_path.display(),
                tag = llama_cpp_tag(),
            )
        })
    }

    fn load_symbols(handle: *mut c_void) -> Result<Self, String> {
        unsafe {
            load_sym::<FnBackendInit>(handle, LAYOUT_MARKER_SYMBOL)?;
            Ok(Self {
                backend_init: load_sym(handle, b"llama_backend_init\0")?,
                backend_free: load_sym(handle, b"llama_backend_free\0")?,
                log_set: load_sym(handle, b"llama_log_set\0")?,
                model_default_params: load_sym(handle, b"llama_model_default_params\0")?,
                context_default_params: load_sym(handle, b"llama_context_default_params\0")?,
                model_load_from_file: load_sym(handle, b"llama_model_load_from_file\0")?,
                model_free: load_sym(handle, b"llama_model_free\0")?,
                model_get_vocab: load_sym(handle, b"llama_model_get_vocab\0")?,
                init_from_model: load_sym(handle, b"llama_init_from_model\0")?,
                free: load_sym(handle, b"llama_free\0")?,
                get_memory: load_sym(handle, b"llama_get_memory\0")?,
                memory_clear: load_sym(handle, b"llama_memory_clear\0")?,
                memory_seq_rm: load_sym(handle, b"llama_memory_seq_rm\0")?,
                memory_seq_cp: load_sym(handle, b"llama_memory_seq_cp\0")?,
                memory_seq_keep: load_sym(handle, b"llama_memory_seq_keep\0")?,
                vocab_n_tokens: load_sym(handle, b"llama_vocab_n_tokens\0")?,
                vocab_is_eog: load_sym(handle, b"llama_vocab_is_eog\0")?,
                vocab_bos: load_sym_opt(handle, b"llama_vocab_bos\0"),
                vocab_eos: load_sym_opt(handle, b"llama_vocab_eos\0"),
                vocab_get_add_bos: load_sym_opt(handle, b"llama_vocab_get_add_bos\0"),
                tokenize: load_sym(handle, b"llama_tokenize\0")?,
                token_to_piece: load_sym(handle, b"llama_token_to_piece\0")?,
                batch_ext_init: load_sym(handle, b"llama_batch_ext_init\0")?,
                batch_ext_free: load_sym(handle, b"llama_batch_ext_free\0")?,
                batch_ext_clear: load_sym(handle, b"llama_batch_ext_clear\0")?,
                batch_ext_add_token: load_sym(handle, b"llama_batch_ext_add_token\0")?,
                batch_ext_set_pos: load_sym(handle, b"llama_batch_ext_set_pos\0")?,
                batch_ext_set_output_logits: load_sym(
                    handle,
                    b"llama_batch_ext_set_output_logits\0",
                )?,
                set_n_threads: load_sym(handle, b"llama_set_n_threads\0")?,
                process: load_sym(handle, b"llama_process\0")?,
                get_logits_ith: load_sym(handle, b"llama_get_logits_ith\0")?,
            })
        }
    }
}

#[derive(Clone, Debug)]
pub struct LlamaConfig {
    pub n_ctx: u32,
    pub n_batch: u32,
    pub n_seq_max: u32,
    pub n_threads: i32,
    pub n_gpu_layers: i32,
    pub gpt2_pretokenizer_compat: bool,
}

impl Default for LlamaConfig {
    fn default() -> Self {
        Self {
            n_ctx: 1024,
            n_batch: 512,
            n_seq_max: 8,
            n_threads: 4,
            n_gpu_layers: 0,
            gpt2_pretokenizer_compat: false,
        }
    }
}

pub(crate) struct ModelSource {
    api: LlamaApi,
    path: PathBuf,
    config: LlamaConfig,
}

impl ModelSource {
    pub fn load(&self) -> Result<LlamaRuntime, String> {
        LlamaRuntime::from_api(self.api.clone(), &self.path, self.config.clone())
    }
}

/// Delay token generation after the first prefill until demand or the specified instant.
pub struct GenerationGate {
    pub until: Instant,
    pub demand: std::sync::mpsc::Receiver<()>,
}

/// Safe in-process `llama.cpp` runtime with persistent prefix KV caching and multi-sequence support.
pub struct LlamaRuntime {
    api: LlamaApi,
    path: PathBuf,
    config: LlamaConfig,
    model: *mut c_void,
    ctx: *mut c_void,
    vocab: *const c_void,
    batch: *mut c_void,
    parallelism: crate::parallelism::Parallelism,
    abort_state: Box<AbortState>,
    n_vocab: usize,
    n_ctx: u32,
    n_batch: u32,
    n_seq_max: u32,
    vocab_blob: String,
    vocab_spans: Vec<(u32, u16)>,
    vocab_is_eog: Vec<bool>,
    vocab_is_zenz_marker: Vec<bool>,
    cached_prefix: Vec<i32>,
    pub(crate) generation_gate: Option<GenerationGate>,
    kaeru_v2_model: bool,
    has_v2_pua_tags: bool,
    add_bos: bool,
    bos_token: i32,
    eos_token: i32,
}

// Safety: LlamaRuntime owns its exclusive llama_context & model and is used via `&mut self`.
unsafe impl Send for LlamaRuntime {}

impl LlamaRuntime {
    pub(crate) fn source(&self) -> ModelSource {
        ModelSource { api: self.api.clone(), path: self.path.clone(), config: self.config.clone() }
    }

    pub fn load(dylib_path: &Path, model_path: &Path, cfg: LlamaConfig) -> Result<Self, String> {
        Self::from_api(LlamaApi::load(dylib_path)?, model_path, cfg)
    }

    pub fn from_api(api: LlamaApi, model_path: &Path, cfg: LlamaConfig) -> Result<Self, String> {
        let prev_active = ACTIVE_LLAMA_RUNTIMES.fetch_add(1, Ordering::AcqRel);
        unsafe {
            (api.log_set)(Some(silent_log), std::ptr::null_mut());
            if prev_active == 0 {
                (api.backend_init)();
            }
        }

        let mut mp = unsafe { (api.model_default_params)() };
        mp.n_gpu_layers = cfg.n_gpu_layers;

        let mut overrides = [LlamaModelKvOverride::default(); 2];
        let (kaeru_v2_model, has_custom_pretokenizer) = std::fs::File::open(model_path)
            .ok()
            .and_then(|mut f| {
                use std::io::Read;
                let mut buf = vec![0u8; 4096];
                let n = f.read(&mut buf).ok()?;
                buf.truncate(n);
                let has = |needle: &[u8]| buf.windows(needle.len()).any(|w| w == needle);
                let is_kaeru_arch = has(b"sarvam-moe") || has(b"qwen3");
                let has_native_pre = is_kaeru_arch || has(b"qwen2") || has(b"olmo2") || has(b"gemma2");
                Some((is_kaeru_arch, has_native_pre))
            })
            .unwrap_or((false, false));
        let skip_gpt2_override = cfg.gpt2_pretokenizer_compat && has_custom_pretokenizer;
        if cfg.gpt2_pretokenizer_compat && !skip_gpt2_override {
            overrides[0].tag = 3; // LLAMA_KV_OVERRIDE_TYPE_STR
            for (i, &b) in b"tokenizer.ggml.pre".iter().enumerate() {
                overrides[0].key[i] = b as c_char;
            }
            let mut val_str = [0 as c_char; 128];
            for (i, &b) in b"gpt-2".iter().enumerate() {
                val_str[i] = b as c_char;
            }
            overrides[0].val = LlamaKvOverrideVal { val_str };
            mp.kv_overrides = overrides.as_ptr();
        }

        let cmodel = CString::new(model_path.to_string_lossy().as_bytes())
            .map_err(|_| "invalid model path")?;
        let model = unsafe { (api.model_load_from_file)(cmodel.as_ptr(), mp) };
        if model.is_null() {
            if ACTIVE_LLAMA_RUNTIMES.fetch_sub(1, Ordering::AcqRel) == 1 {
                unsafe { (api.backend_free)() };
            }
            return Err(format!(
                "llama_model_load_from_file failed for {}",
                model_path.display()
            ));
        }

        let mut abort_state = Box::<AbortState>::default();

        let mut cp = unsafe { (api.context_default_params)() };
        cp.n_ctx = cfg.n_ctx;
        cp.n_batch = cfg.n_batch;
        cp.n_ubatch = cfg.n_batch.min(192);
        cp.n_seq_max = cfg.n_seq_max.max(2);
        let cpu = cfg.n_gpu_layers == 0;
        let threads = cfg.n_threads.max(1);
        let parallelism = crate::parallelism::Parallelism::new(if cpu { threads } else { 1 });
        cp.n_threads = if cpu { parallelism.width() } else { threads };
        cp.n_threads_batch = cp.n_threads;
        cp.flash_attn_type = 1; // LLAMA_FLASH_ATTN_TYPE_ENABLED (required for Q8_0 V cache)
        cp.type_k = 8; // GGML_TYPE_Q8_0 (50% smaller KV cache vs FP16, zero accuracy drop)
        cp.type_v = 8; // GGML_TYPE_Q8_0
        cp.no_perf = true;
        cp.kv_unified = true;
        cp.abort_callback = Some(abort_cb);
        cp.abort_callback_data = (&mut *abort_state) as *mut AbortState as *mut c_void;

        let ctx = unsafe { (api.init_from_model)(model, cp) };
        if ctx.is_null() {
            unsafe {
                (api.model_free)(model);
            }
            if ACTIVE_LLAMA_RUNTIMES.fetch_sub(1, Ordering::AcqRel) == 1 {
                unsafe { (api.backend_free)() };
            }
            return Err("llama_init_from_model failed".into());
        }

        let vocab = unsafe { (api.model_get_vocab)(model) };
        let batch = unsafe { (api.batch_ext_init)(ctx) };
        if batch.is_null() {
            unsafe {
                (api.free)(ctx);
                (api.model_free)(model);
            }
            if ACTIVE_LLAMA_RUNTIMES.fetch_sub(1, Ordering::AcqRel) == 1 {
                unsafe { (api.backend_free)() };
            }
            return Err("llama_batch_ext_init failed".into());
        }

        let n_vocab = unsafe { (api.vocab_n_tokens)(vocab) }.max(0) as usize;
        // Pack all token pieces into ONE contiguous String + (offset, len) spans instead of
        // N separate heap Strings (~10 MiB less allocator overhead on 100k-vocab models!).
        let mut vocab_blob = String::with_capacity(n_vocab * 8);
        let mut vocab_spans = Vec::with_capacity(n_vocab);
        let mut vocab_is_eog = Vec::with_capacity(n_vocab);
        let mut vocab_is_zenz_marker = Vec::with_capacity(n_vocab);
        let mut buf = [0u8; 512];
        for tok in 0..n_vocab {
            let eog = unsafe { (api.vocab_is_eog)(vocab, tok as i32) };
            let len = unsafe {
                (api.token_to_piece)(
                    vocab,
                    tok as i32,
                    buf.as_mut_ptr() as *mut c_char,
                    buf.len() as i32,
                    0,
                    false,
                )
            };
            let off = vocab_blob.len() as u32;
            let mut plen = 0u16;
            let mut is_marker = false;
            if len > 0 && (len as usize) <= buf.len() {
                let piece = String::from_utf8_lossy(&buf[..len as usize]);
                is_marker = piece
                    .chars()
                    .any(|c| ('\u{ee00}'..='\u{ee0f}').contains(&c));
                let bytes_len = piece.len().min(u16::MAX as usize);
                vocab_blob.push_str(&piece[..bytes_len]);
                plen = bytes_len as u16;
            } else {
                // Also inspect special tokens (`special = true`) so zenz/Kaeru PUA control tokens
                // `\uee00..\uee0f` are accurately flagged as markers / stop tokens!
                let slen = unsafe {
                    (api.token_to_piece)(
                        vocab,
                        tok as i32,
                        buf.as_mut_ptr() as *mut c_char,
                        buf.len() as i32,
                        0,
                        true,
                    )
                };
                if slen > 0 && (slen as usize) <= buf.len() {
                    let piece = String::from_utf8_lossy(&buf[..slen as usize]);
                    is_marker = piece
                        .chars()
                        .any(|c| ('\u{ee00}'..='\u{ee0f}').contains(&c));
                }
            }
            vocab_is_eog.push(eog);
            vocab_is_zenz_marker.push(is_marker);
            vocab_spans.push((off, plen));
        }
        vocab_blob.shrink_to_fit();

        let add_bos = api
            .vocab_get_add_bos
            .map(|f| unsafe { f(vocab) })
            .unwrap_or(true);
        let bos_token = api
            .vocab_bos
            .map(|f| unsafe { f(vocab) })
            .unwrap_or(1);
        let eos_token = api
            .vocab_eos
            .map(|f| unsafe { f(vocab) })
            .unwrap_or(2);

        // Detect Kaeru v2 dedicated single-token PUA tags (`\u{ee09}` typo, `\u{ee0a}` pred, `\u{ee0b}` en)
        // as distinct from v1 models which used multi-token `\u{ee03}TYPO` / `\u{ee03}en`.
        let has_single_pua_piece = |target: &str| -> bool {
            vocab_spans.iter().any(|&(off, len)| {
                let start = off as usize;
                let end = start + (len as usize);
                vocab_blob.get(start..end) == Some(target)
            })
        };
        let has_v2_pua_tags = has_single_pua_piece("\u{ee09}")
            && has_single_pua_piece("\u{ee0a}")
            && has_single_pua_piece("\u{ee0b}");

        trim_process_heap();

        Ok(Self {
            api,
            path: model_path.to_owned(),
            config: cfg.clone(),
            model,
            ctx,
            vocab,
            batch,
            parallelism,
            abort_state,
            n_vocab,
            n_ctx: cfg.n_ctx,
            n_batch: cfg.n_batch.max(1),
            n_seq_max: cfg.n_seq_max.max(2),
            vocab_blob,
            vocab_spans,
            vocab_is_eog,
            vocab_is_zenz_marker,
            cached_prefix: Vec::new(),
            generation_gate: None,
            kaeru_v2_model,
            has_v2_pua_tags,
            add_bos,
            bos_token,
            eos_token,
        })
    }

    /// True when the loaded GGUF is a native Kaeru Qwen3/Sarvam-MoE model.
    #[inline]
    pub fn is_kaeru_v2(&self) -> bool {
        self.kaeru_v2_model
    }

    /// True when the loaded GGUF uses Kaeru v2 dedicated single-token PUA task tags
    /// (`\u{ee09}` typo, `\u{ee0a}` pred, `\u{ee0b}` en) and normal-token PUA encoding.
    #[inline]
    pub fn has_v2_pua_tags(&self) -> bool {
        self.has_v2_pua_tags
    }

    /// Whether the GGUF tokenizer metadata requests automatic BOS insertion (`false` on Kaeru v2).
    #[inline]
    pub fn add_bos(&self) -> bool {
        self.add_bos
    }

    #[inline]
    pub fn bos_token(&self) -> i32 {
        self.bos_token
    }

    #[inline]
    pub fn eos_token(&self) -> i32 {
        self.eos_token
    }

    /// On Kaeru v2 (`Kaeru-Bilingual-v2`), PUA tokens `\u{ee00}..\u{ee0f}` are normal ByteLevel
    /// tokens (`special=false`), so `parse_special=false` matches HuggingFace bit-for-bit.
    #[inline]
    pub fn prompt_parse_special(&self) -> bool {
        !self.has_v2_pua_tags
    }

    /// Tokenizes a zenz/Kaeru prompt honoring GGUF `add_bos` and `parse_special` semantics.
    pub fn tokenize_prompt_str(&self, prompt: &str) -> Result<Vec<i32>, String> {
        self.tokenize(prompt, self.add_bos, self.prompt_parse_special())
    }

    #[inline]
    pub fn is_zenz_model(&self) -> bool {
        self.vocab_is_zenz_marker.iter().any(|&b| b)
    }

    #[inline]
    pub fn n_vocab(&self) -> usize {
        self.n_vocab
    }

    #[inline]
    pub(crate) fn branch_capacity(&self, source: i32) -> usize {
        // Reserve sequence zero and the auxiliary source (always the last slot).
        let slots = self.n_seq_max - 1 - u32::from(source != 0);
        slots.min(self.n_batch).max(1) as usize
    }

    #[inline]
    pub(crate) fn draft_capacity(&self, pos: i32, beam_width: usize) -> usize {
        if self.parallelism.width() <= 1 || self.parallelism.width() < self.config.n_threads {
            return 0;
        }
        self.spare_batch_slots(pos, beam_width)
    }

    fn spare_batch_slots(&self, pos: i32, beam_width: usize) -> usize {
        // The previous bank can still own KV cells after a beam collapses.
        let reserved = (pos as usize).saturating_mul(beam_width);
        (self.n_ctx as usize)
            .saturating_sub(reserved)
            .min(self.n_batch as usize)
            .saturating_sub(1)
    }

    #[inline]
    pub fn n_seq_max(&self) -> u32 {
        self.n_seq_max
    }

    #[inline]
    pub fn n_ctx(&self) -> u32 {
        self.n_ctx
    }

    #[inline]
    pub fn token_piece(&self, token: i32) -> &str {
        self.vocab_spans
            .get(token as usize)
            .and_then(|&(off, len)| {
                let start = off as usize;
                let end = start + (len as usize);
                self.vocab_blob.get(start..end)
            })
            .unwrap_or("")
    }

    #[inline]
    pub(crate) fn is_eog(&self, token: i32) -> bool {
        self.vocab_is_eog
            .get(token as usize)
            .copied()
            .unwrap_or(false)
    }

    #[inline]
    pub fn is_stop_token(&self, token: i32) -> bool {
        let idx = token as usize;
        self.vocab_is_eog.get(idx).copied().unwrap_or(true)
            || self.vocab_is_zenz_marker.get(idx).copied().unwrap_or(false)
    }

    pub(crate) fn set_job(&mut self, job: Option<InferenceLimits>) {
        self.generation_gate = None;
        self.abort_state.job = job;
        self.abort_state.deadline = None;
    }

    pub(crate) fn job(&self) -> Option<&InferenceLimits> {
        self.abort_state.job.as_ref()
    }

    pub(crate) fn check_job(&self) -> Result<(), String> {
        if self.job().is_some_and(InferenceLimits::stopped) {
            return Err("automatic inference cancelled or expired; discard this preview".into());
        }
        Ok(())
    }

    pub fn set_deadline(&mut self, budget: Duration) {
        let end = Instant::now() + budget;
        self.abort_state.deadline = Some(self.job().map_or(end, |job| job.deadline.min(end)));
    }

    pub fn clear_deadline(&mut self) {
        release_metrics::record_deadline(self.abort_state.deadline.take());
    }

    pub fn is_aborted(&self) -> bool {
        abort_cb((&*self.abort_state) as *const AbortState as *mut c_void)
    }

    pub fn tokenize(&self, text: &str, add_special: bool, parse_special: bool) -> Result<Vec<i32>, String> {
        let len = i32::try_from(text.len()).map_err(|_| "text exceeds llama_tokenize byte limit")?;
        let encode = |tokens: &mut [i32]| unsafe {
            (self.api.tokenize)(
                self.vocab,
                text.as_ptr() as *const c_char,
                len,
                tokens.as_mut_ptr(),
                tokens.len() as i32,
                add_special,
                parse_special,
            )
        };
        // Most IME inputs fit in one pass, including BOS/EOS and byte tokens.
        let mut tokens = vec![0; (text.len() + 2).min(256)];
        let mut got = encode(&mut tokens);
        if got < 0 && got != i32::MIN {
            tokens.resize((-got) as usize, 0);
            got = encode(&mut tokens);
        }
        if got < 0 || got as usize > tokens.len() {
            release_metrics::record_failure();
            return Err(format!("llama_tokenize returned {got} for {} slots. Check model and tokenizer compatibility.", tokens.len()));
        }
        tokens.truncate(got as usize);
        Ok(tokens)
    }

    pub fn clear_kv(&mut self) {
        let mem = unsafe { (self.api.get_memory)(self.ctx) };
        unsafe { (self.api.memory_clear)(mem, false) };
        self.cached_prefix.clear();
    }

    pub fn keep_only_seq(&mut self, seq_id: i32) {
        let mem = unsafe { (self.api.get_memory)(self.ctx) };
        unsafe { (self.api.memory_seq_keep)(mem, seq_id) };
    }

    pub fn rm_seq(&mut self, seq_id: i32, p0: i32, p1: i32) {
        let mem = unsafe { (self.api.get_memory)(self.ctx) };
        unsafe {
            (self.api.memory_seq_rm)(mem, seq_id, p0, p1);
        }
    }

    pub fn cp_seq(&mut self, src: i32, dst: i32, p0: i32, p1: i32) {
        let mem = unsafe { (self.api.get_memory)(self.ctx) };
        unsafe {
            (self.api.memory_seq_cp)(mem, src, dst, p0, p1);
        }
    }

    /// Decodes `prefix` on `seq_id = 0`, reusing any matching KV prefix from previous calls!
    /// After this returns `Ok(last_idx)`, `logits_slice(last_idx)` holds the next-token logits
    /// right after `prefix` (if at least 1 token was decoded; if 100% cached, re-evaluates last token).
    pub fn eval_prefix_cached(&mut self, prefix: &[i32]) -> Result<i32, String> {
        self.check_job()?;
        if prefix.is_empty() {
            release_metrics::record_failure();
            return Err("empty prefix".into());
        }
        if prefix.len() + 64 >= self.n_ctx as usize {
            release_metrics::record_failure();
            return Err("prefix exceeds context window".into());
        }
        let mem = unsafe { (self.api.get_memory)(self.ctx) };
        // Drop any secondary sequences from previous beam/lattice runs
        unsafe { (self.api.memory_seq_keep)(mem, 0) };

        // Longest common prefix with cached `seq_id = 0` (leave at least 1 token to produce fresh logits)
        let max_lcp = prefix.len().saturating_sub(1).min(self.cached_prefix.len());
        let mut lcp = 0usize;
        while lcp < max_lcp && prefix[lcp] == self.cached_prefix[lcp] {
            lcp += 1;
        }

        // A cancelled prefill must never advertise an incomplete prefix as reusable.
        self.cached_prefix.truncate(lcp);
        if lcp == 0 {
            unsafe { (self.api.memory_clear)(mem, false) };
        } else {
            unsafe {
                (self.api.memory_seq_rm)(mem, 0, lcp as i32, -1);
            }
        }

        let (last_idx, _) = self.decode_prefix(0, prefix, lcp, &[])?;
        self.cached_prefix.extend_from_slice(&prefix[lcp..]);
        release_metrics::record_prefix(prefix.len(), lcp);
        if let Some(gate) = self.generation_gate.take() {
            let until = self.abort_state.deadline.map_or(gate.until, |end| end.min(gate.until));
            let _ = gate.demand.recv_timeout(until.saturating_duration_since(Instant::now()));
            self.check_job()?;
        }
        Ok(last_idx)
    }

    pub(crate) fn fits_pair(&self, a: &[i32], b: &[i32]) -> bool {
        let tokens = a.len() + b.len();
        !self.cached_prefix.is_empty() && !a.is_empty() && !b.is_empty()
            && self.n_seq_max >= 7 && self.n_batch >= 4
            && tokens <= self.n_batch.min(192) as usize
            && self.cached_prefix.len() + tokens + 64 < self.n_ctx as usize
    }

    pub(crate) fn prefill_branch(&mut self, source: i32, prompt: &[i32]) -> Result<i32, String> {
        if self.is_aborted() {
            return Err("prediction cancelled before prefill".into());
        }
        self.rm_seq(source, -1, -1);
        self.decode_prefix(source, prompt, 0, &[]).map(|(idx, _)| idx)
    }

    /// Keep the conversion prompt on seq 0 for Space. Seeds use seqs 1 through 3.
    pub(crate) fn auxiliary_prefix(&mut self, prefix: &[i32]) -> Result<(i32, i32), String> {
        self.prefill_auxiliary(prefix, &[])
            .map(|(seq, idx, _)| (seq, idx))
    }

    fn prefill_auxiliary(
        &mut self,
        prefix: &[i32],
        draft: &[i32],
    ) -> Result<(i32, i32, Vec<i32>), String> {
        if self.n_seq_max < 5
            || prefix.is_empty()
            || self.cached_prefix.is_empty()
            || self.cached_prefix.len() + prefix.len() + 64 >= self.n_ctx as usize
        {
            return self
                .eval_prefix_cached(prefix)
                .map(|idx| (0, idx, Vec::new()));
        }
        self.check_job()?;
        self.keep_only_seq(0);
        self.rm_seq(0, self.cached_prefix.len() as i32, -1);
        let seq = self.n_seq_max as i32 - 1;
        let (idx, batch) = self.decode_prefix(seq, prefix, 0, draft)?;
        Ok((seq, idx, batch))
    }

    /// Verify the proposed suffix in one causal batch. Only positions before
    /// the first disagreement belong to the greedy path.
    pub(crate) fn greedy_with_draft(
        &mut self,
        prefix: &[i32],
        draft: &str,
        limit: usize,
    ) -> Result<DraftOutput, String> {
        let draft = self.tokenize(draft, false, false)?;
        let (seq, mut idx, batch) =
            self.prefill_auxiliary(prefix, &draft[..draft.len().min(limit).min(64)])?;
        let mut pending = draft.iter().copied().zip(batch);
        let mut can_retry = true;
        let mut text = String::new();
        let mut logp = 0.;
        let mut change_logp = None;
        let mut alternatives = Vec::new();
        for step in 0..limit {
            if self.is_aborted() {
                return Err("correction cancelled before EOS".into());
            }
            let logits = self.logits_slice(idx)?;
            let top = top_k_log_probs(logits, 4);
            let &(tok, token_logp) = top.first().ok_or("missing correction logits")?;
            for &(other, lp) in &top[1..] {
                if token_logp - lp <= 4. && (self.is_eog(other) || !self.is_stop_token(other)) {
                    alternatives.push((text.len(), other, token_logp - lp));
                }
            }
            logp += token_logp;
            if change_logp.is_none()
                && draft.get(step) != Some(&tok)
                && (step < draft.len() || !self.is_eog(tok))
            {
                change_logp = Some(token_logp);
            }
            if !logp.is_finite() {
                return Err("non-finite correction probability".into());
            }
            if self.is_eog(tok) {
                return Ok(DraftOutput {
                    text,
                    confidence: DraftConfidence {
                        mean_logp: logp / (step + 1) as f32,
                        change_logp,
                    },
                    alternatives,
                });
            }
            if self.is_stop_token(tok) {
                return Err("unexpected control marker before correction EOS".into());
            }
            text.push_str(self.token_piece(tok));
            let pos = (prefix.len() + step) as i32;
            if let Some((guess, row)) = pending.next() {
                if guess == tok {
                    idx = row;
                    continue;
                }
                self.rm_seq(seq, pos, -1);
                // Recompute only within the freed KV range. Keep confidence relative
                // to the original draft even if the correction skipped a token.
                let mut tail = &draft[step + 1..][..pending.len().min(4)];
                if tail.first() == Some(&tok) {
                    tail = &tail[1..];
                }
                if !can_retry {
                    tail = &[];
                }
                can_retry = false;
                let items: Vec<_> = std::iter::once(tok)
                    .chain(tail.iter().copied())
                    .enumerate()
                    .map(|(i, t)| (seq, t, pos + i as i32))
                    .collect();
                let mut rows = self.decode_step_multi(&items)?.into_iter();
                idx = rows.next().unwrap();
                pending = tail.iter().copied().zip(rows);
            } else {
                idx = self.decode_step_multi(&[(seq, tok, pos)])?[0];
            }
        }
        Err("correction reached the token limit before EOS".into())
    }

    fn decode_prefix(
        &mut self,
        seq: i32,
        prefix: &[i32],
        lcp: usize,
        draft: &[i32],
    ) -> Result<(i32, Vec<i32>), String> {
        let mut batch = Vec::new();
        let delta = &prefix[lcp..];
        let mut last_idx = 0i32;
        let chunk_size = (self.n_batch as usize).clamp(1, 256);
        let mut offset = 0usize;
        while offset < delta.len() {
            let end = (offset + chunk_size).min(delta.len());
            let chunk = &delta[offset..end];
            let tail = if end == delta.len() { draft } else { &[] };
            unsafe { (self.api.batch_ext_clear)(self.batch) };
            for (i, &tok) in chunk.iter().chain(tail).take(chunk_size).enumerate() {
                let idx = unsafe { (self.api.batch_ext_add_token)(self.batch, seq, tok) };
                let pos = (lcp + offset + i) as i32;
                unsafe { (self.api.batch_ext_set_pos)(self.batch, idx, &pos) };
                if pos + 1 >= prefix.len() as i32 {
                    unsafe { (self.api.batch_ext_set_output_logits)(self.batch, idx, true) };
                    if i < chunk.len() {
                        last_idx = idx;
                    } else {
                        batch.push(idx);
                    }
                }
            }
            self.check_job()?;
            let rc = self.process_decode_batch(seq == 0 && offset == 0);
            if rc != 0 {
                return Err(format!("llama_process prefix decode failed (rc={rc})"));
            }
            offset = end;
        }
        Ok((last_idx, batch))
    }

    /// Evaluates a batch of `(seq_id, token, pos)` entries in ONE `llama_process` call,
    /// requesting output logits for every item. Returns the batch indices in the same order.
    pub fn decode_step_multi(&mut self, items: &[(i32, i32, i32)]) -> Result<Vec<i32>, String> {
        self.check_job()?;
        if items.is_empty() {
            return Ok(Vec::new());
        }
        unsafe { (self.api.batch_ext_clear)(self.batch) };
        let mut indices = Vec::with_capacity(items.len());
        for (i, &(seq_id, tok, pos)) in items.iter().enumerate() {
            let idx = unsafe { (self.api.batch_ext_add_token)(self.batch, seq_id, tok) };
            let accepted = idx >= 0 && unsafe {
                (self.api.batch_ext_set_pos)(self.batch, idx, &pos)
                    && (self.api.batch_ext_set_output_logits)(self.batch, idx, true)
            };
            if !accepted {
                release_metrics::record_failure();
                return Err(format!("llama rejected row {i} (index {idx}), check batch and sequence limits"));
            }
            indices.push(idx);
        }
        let rc = self.process_decode_batch(false);
        if rc != 0 {
            return Err(format!("llama_process multi-step failed (rc={rc})"));
        }
        Ok(indices)
    }

    // Some decoders deliberately recover from a failed step with partial candidates.
    // Observe the return code before the decoder makes that decision.
    fn process_decode_batch(&mut self, primary_prefill: bool) -> i32 {
        let threads = (self.config.n_gpu_layers == 0).then_some(self.parallelism.width());
        let start = self.parallelism.start();
        let rc = release_metrics::measure_decode(threads, || unsafe {
            (self.api.process)(self.ctx, LLAMA_PROCESS_TYPE_DECODE, self.batch)
        });
        if let Some(n) = self.parallelism.finish(start, primary_prefill && rc == 0) {
            unsafe { (self.api.set_n_threads)(self.ctx, n, n) };
        }
        // Aborted llama.cpp batches can leave partially written KV entries.
        if rc != 0 {
            self.clear_kv();
        }
        rc
    }

    /// Returns the raw logits slice for batch output index `idx`.
    #[inline]
    pub fn logits_slice(&self, idx: i32) -> Result<&[f32], String> {
        let ptr = unsafe { (self.api.get_logits_ith)(self.ctx, idx) };
        if ptr.is_null() {
            release_metrics::record_failure();
            return Err(format!("null logits for idx={idx}"));
        }
        Ok(unsafe { std::slice::from_raw_parts(ptr, self.n_vocab) })
    }

    /// Computes exact sum of log-probabilities `sum log P(tok_t | prefix, tok_<t>)` for each candidate
    /// suffix sequence, sharing the KV cache of `prefix` across all candidates!
    pub fn score_suffixes_against_prefix(
        &mut self,
        prefix: &[i32],
        suffixes: &[Vec<i32>],
        include_stop_bonus: bool,
    ) -> Result<Vec<f32>, String> {
        if suffixes.is_empty() {
            return Ok(Vec::new());
        }
        // A short comparison fits entirely on auxiliary sequences. Keep the
        // typed prefix warm, including when a correction disagrees with it.
        let (source, first_idx) = if prefix != self.cached_prefix
            && suffixes.len() + 2 <= self.n_seq_max as usize
            && suffixes.iter().map(Vec::len).sum::<usize>() <= 64
        {
            self.auxiliary_prefix(prefix)?
        } else {
            (0, self.eval_prefix_cached(prefix)?)
        };
        let first_logits = self.logits_slice(first_idx)?;
        let first_lse = log_sum_exp(first_logits);

        let prefix_len = prefix.len() as i32;
        let mut scores = vec![0.0f32; suffixes.len()];

        // Score token 0 of every suffix from the already-computed prefix logits!
        for (i, suf) in suffixes.iter().enumerate() {
            if let Some(&t0) = suf.first() {
                if (t0 as usize) < first_logits.len() {
                    scores[i] += first_logits[t0 as usize] - first_lse;
                }
            }
        }

        // Only a sequence-zero prefix can require multiple groups.
        let max_parallel = (self.n_seq_max as usize).saturating_sub(1).max(1);
        let mut chunk_start = 0usize;
        while chunk_start < suffixes.len() {
            if self.is_aborted() {
                release_metrics::record_failure();
                return Err("deadline exceeded during suffix scoring".into());
            }
            let chunk_end = (chunk_start + max_parallel).min(suffixes.len());
            let chunk = &suffixes[chunk_start..chunk_end];

            if source == 0 {
                self.keep_only_seq(0);
            }
            let mut active: Vec<(usize, i32)> = Vec::new();
            for (local_i, suf) in chunk.iter().enumerate() {
                if suf.len() > 1 || (include_stop_bonus && !suf.is_empty()) {
                    let seq_id = (local_i + 1) as i32;
                    self.cp_seq(source, seq_id, 0, prefix_len);
                    active.push((chunk_start + local_i, seq_id));
                }
            }

            let max_len = chunk.iter().map(Vec::len).max().unwrap_or(0);
            // TRUE Prefill-Only Batched Scoring: pack ALL `(seq_id, suf[t], prefix_len + t)` entries
            // across all active candidates and token positions into `n_batch`-sized `llama_process`
            // calls (typically 1-2 GEMM passes total instead of `max_len` separate token-by-token calls!).
            let batch_cap = (self.n_batch as usize).clamp(16, 192);
            let mut batch_items: Vec<(i32, i32, i32)> = Vec::with_capacity(batch_cap);
            let mut targets: Vec<(usize, Option<i32>)> = Vec::with_capacity(batch_cap);

            let flush_batch = |rt: &mut Self,
                               items: &mut Vec<(i32, i32, i32)>,
                               tgts: &mut Vec<(usize, Option<i32>)>,
                               scores: &mut [f32]|
             -> Result<(), String> {
                if items.is_empty() {
                    return Ok(());
                }
                let idxs = rt.decode_step_multi(items)?;
                for (b_i, &(cand_i, next_opt)) in tgts.iter().enumerate() {
                    let logits = rt.logits_slice(idxs[b_i])?;
                    let lse = log_sum_exp(logits);
                    if let Some(nt) = next_opt {
                        if (nt as usize) < logits.len() {
                            scores[cand_i] += logits[nt as usize] - lse;
                        }
                    } else if include_stop_bonus {
                        let mut best_stop = f32::NEG_INFINITY;
                        for (tid, &lv) in logits.iter().enumerate() {
                            if rt.is_stop_token(tid as i32) && lv > best_stop {
                                best_stop = lv;
                            }
                        }
                        if best_stop.is_finite() {
                            scores[cand_i] += best_stop - lse;
                        }
                    }
                }
                items.clear();
                tgts.clear();
                Ok(())
            };

            // Iterate `t` outer so every `seq_id` receives tokens in strictly ascending `pos` order.
            for t in 0..max_len {
                if self.is_aborted() {
                    release_metrics::record_failure();
                    return Err("deadline exceeded during suffix scoring".into());
                }
                for &(cand_i, seq_id) in &active {
                    let suf = &suffixes[cand_i];
                    if t < suf.len() {
                        let next_tok = suf.get(t + 1).copied();
                        if next_tok.is_some() || include_stop_bonus {
                            if batch_items.len() >= batch_cap {
                                flush_batch(self, &mut batch_items, &mut targets, &mut scores)?;
                            }
                            batch_items.push((seq_id, suf[t], prefix_len + t as i32));
                            targets.push((cand_i, next_tok));
                        }
                    }
                }
            }
            flush_batch(self, &mut batch_items, &mut targets, &mut scores)?;

            chunk_start = chunk_end;
        }

        // Restore clean seq 0 prefix cache
        self.keep_only_seq(0);
        Ok(scores)
    }
}

impl Drop for LlamaRuntime {
    fn drop(&mut self) {
        unsafe {
            (self.api.batch_ext_free)(self.batch);
            (self.api.free)(self.ctx);
            (self.api.model_free)(self.model);
        }
        if ACTIVE_LLAMA_RUNTIMES.fetch_sub(1, Ordering::AcqRel) == 1 {
            unsafe {
                (self.api.backend_free)();
            }
        }
        trim_process_heap();
    }
}

/// Computes `log(sum(exp(x_i)))` stably.
#[inline]
pub fn log_sum_exp(logits: &[f32]) -> f32 {
    let mut max_v = f32::NEG_INFINITY;
    for &v in logits {
        if v > max_v {
            max_v = v;
        }
    }
    log_sum_exp_with_max(logits, max_v)
}

fn log_sum_exp_with_max(logits: &[f32], max_v: f32) -> f32 {
    if !max_v.is_finite() {
        return 0.0;
    }
    let mut sum = 0.0f64;
    for &v in logits {
        sum += ((v - max_v) as f64).exp();
    }
    max_v + (sum.ln() as f32)
}

/// Greedy decoding needs only the first maximum, without probability normalization.
pub(crate) fn greedy_token(logits: &[f32]) -> Option<i32> {
    let mut best = 0;
    for (i, &v) in logits.iter().enumerate().skip(1) {
        if v > logits[best] {
            best = i;
        }
    }
    (!logits.is_empty()).then_some(best as i32)
}

/// Extracts top-K `(token_id, log_prob)` pairs from `logits` without full sorting.
pub fn top_k_log_probs(logits: &[f32], k: usize) -> Vec<(i32, f32)> {
    let k = k.min(logits.len());
    if k == 0 {
        return Vec::new();
    }
    let mut best: Vec<(i32, f32)> = Vec::with_capacity(k + 1);
    let mut min_in_best = f32::NEG_INFINITY;
    for (i, &v) in logits.iter().enumerate() {
        if best.len() < k {
            best.push((i as i32, v));
            if best.len() == k {
                best.sort_by(|a, b| b.1.total_cmp(&a.1));
                min_in_best = best[k - 1].1;
            }
        } else if v > min_in_best {
            best[k - 1] = (i as i32, v);
            let mut j = k - 1;
            while j > 0 && best[j].1 > best[j - 1].1 {
                best.swap(j, j - 1);
                j -= 1;
            }
            min_in_best = best[k - 1].1;
        }
    }
    let lse = if best[0].1.is_finite() {
        log_sum_exp_with_max(logits, best[0].1)
    } else {
        log_sum_exp(logits)
    };
    for item in &mut best {
        item.1 -= lse;
    }
    best
}

#[cfg(target_os = "linux")]
pub fn trim_process_heap() {
    extern "C" {
        fn malloc_trim(pad: libc::size_t) -> libc::c_int;
    }
    unsafe {
        let _ = malloc_trim(0);
    }
}

#[cfg(not(target_os = "linux"))]
pub fn trim_process_heap() {}

#[test]
fn abort_observes_job_between_steps_and_cancel_during_decode() {
    let cancel = Arc::new(AtomicBool::new(false));
    let mut state = AbortState {
        job: Some(InferenceLimits {
            cancel: cancel.clone(),
            deadline: Instant::now(),
        }),
        deadline: None,
    };
    let aborted = |s: &mut AbortState| abort_cb(std::ptr::from_mut(s).cast());
    assert!(aborted(&mut state));
    state.job.as_mut().unwrap().deadline = Instant::now() + Duration::from_secs(10);
    state.deadline = Some(Instant::now());
    assert!(aborted(&mut state));
    state.deadline = None;
    assert!(!aborted(&mut state));
    cancel.store(true, Ordering::Relaxed);
    assert!(aborted(&mut state));
}

#[test]
fn greedy_token_matches_first_rank_even_on_ties() {
    for logits in [&[][..], &[0.0], &[0.0, -1.0, 1.0, 1.0], &[-3.0, -3.0]] {
        assert_eq!(greedy_token(logits), top_k_log_probs(logits, 1).first().map(|p| p.0));
    }
}

#[cfg(test)]
#[cfg(target_os = "linux")]
fn test_runtime() -> Option<LlamaRuntime> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let model = root.join("models/kaeru-large-Q5_K_M.gguf");
    let lib = root.join(".experiments/llama-build-v2/bin/libllama.so");
    if !model.is_file() || !lib.is_file() {
        eprintln!("skipping draft check: install Kaeru Large and libllama.so");
        return None;
    }
    Some(
        LlamaRuntime::load(
            &lib,
            &model,
            LlamaConfig {
                gpt2_pretokenizer_compat: true,
                ..Default::default()
            },
        )
        .unwrap(),
    )
}

#[test]
#[cfg(target_os = "linux")]
fn verified_tail_matches_serial_decode_after_a_mismatch() {
    use crate::{
        ConversionEngine, ConvertRequest, EngineConfig, KanjiReadingsTable, PersonalIndex,
        VocabTrie,
    };
    let lex = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.experiments/v2-assets/lexicon");
    if !lex.is_dir() {
        eprintln!("skipping tail verification: install the lexicon");
        return;
    }
    let Some(rt) = test_runtime() else { return };
    let mut engine = ConversionEngine::new(
        rt,
        KanjiReadingsTable::open(&lex.join("kanji_readings.klex")).unwrap(),
        VocabTrie::open(&lex.join("vocab_trie.klex")).unwrap(),
        PersonalIndex::new(100),
        EngineConfig {
            beam_width: 1,
            ..Default::default()
        },
    );
    let batch = engine.llama.n_batch;
    let limit = engine.llama.n_ctx() as i32 / 2;
    assert_eq!(engine.llama.draft_capacity(limit, 2), 0);
    assert_eq!(engine.llama.spare_batch_slots(limit, 2), 0);
    assert_eq!(engine.llama.spare_batch_slots(limit - 1, 2), 1);
    // Limit only the Rust batch builder. llama.cpp needs room for all sequence IDs.
    for (reading, expected) in [
        ("きょうもはれました", "今日も晴れました"),
        ("きょうもいいてんき", "今日もいい天気"),
        ("きょうもはれました", "今日も晴れました"),
    ] {
        let req = ConvertRequest {
            reading: reading.into(),
            allow_typos: false,
            budget_ms: 5000,
            ..Default::default()
        };
        let mut run = |cap| {
            engine.llama.n_batch = cap;
            let result = engine.convert(&req).unwrap();
            assert_eq!(result.candidates[0].source, "cursor_beam");
            result
                .candidates
                .into_iter()
                .map(|c| c.text)
                .collect::<Vec<_>>()
        };
        let serial = run(1);
        assert_eq!(serial[0], expected);
        assert_eq!(run(batch), serial, "check unverified KV after {reading}");
    }
}

#[test]
#[cfg(target_os = "linux")]
fn paired_predictions_match_separate_prompts_and_keep_conversion() {
    use crate::completion::Prediction;
    let Some(mut rt) = test_runtime() else { return };
    let prefix = rt.tokenize_prompt_str("\u{ee00}ヨテイ\u{ee01}").unwrap();
    let a = rt.tokenize_prompt_str("\u{ee0a}\u{ee02}明日の\u{ee00}ヨテイ\u{ee01}").unwrap();
    let b = rt.tokenize("明日の\n予定", true, false).unwrap();
    let idx = rt.eval_prefix_cached(&prefix).unwrap();
    assert!(rt.fits_pair(&a, &b));
    assert!(!rt.fits_pair(&[], &b));
    assert!(!rt.fits_pair(&a, &[0; 192]));
    let expected = greedy_token(rt.logits_slice(idx).unwrap());
    let (first, second) = Prediction::paired(&mut rt, &a, &b).unwrap();
    assert!(!first.is_empty());
    for (kind, prompt, paired) in [(Prediction::Reading, a, first), (Prediction::Continuation, b, second)] {
        let (seq, row) = rt.auxiliary_prefix(&prompt).unwrap();
        let single = kind.generate(&mut rt, seq, row, prompt.len() as i32, 2).unwrap();
        assert_eq!(paired.len(), single.len());
        for (x, y) in paired.iter().zip(single) {
            assert_eq!(x.text, y.text);
            assert!((x.mean_log_prob - y.mean_log_prob).abs() < 1e-4);
        }
    }
    assert_eq!(rt.cached_prefix, prefix);
    let idx = rt.eval_prefix_cached(&prefix).unwrap();
    assert_eq!(greedy_token(rt.logits_slice(idx).unwrap()), expected);
}

#[test]
#[cfg(target_os = "linux")]
fn greedy_draft_preserves_output_and_conversion_cache() {
    let Some(mut rt) = test_runtime() else { return };
    let tags = "\u{ee00}".repeat(300);
    let tag = rt.tokenize("\u{ee00}", false, true).unwrap();
    assert_eq!(tag.len(), 1);
    assert_eq!(rt.tokenize(&tags, false, true).unwrap(), tag.repeat(300));
    let normal = rt
        .tokenize_prompt_str("\u{ee00}レンラククダササイ\u{ee01}")
        .unwrap();
    let repair = rt
        .tokenize_prompt_str("\u{ee09}\u{ee00}レンラククダササイ\u{ee01}")
        .unwrap();
    rt.eval_prefix_cached(&normal).unwrap();
    let DraftOutput {
        text: expected,
        confidence: lp,
        alternatives: expected_alternatives,
    } = rt.greedy_with_draft(&repair, "", 24).unwrap();
    assert_eq!(expected, "連絡ください");
    for draft in [
        "連絡ください",
        "会議",
        "会議ください",
        "ご連絡ください",
        "会議くるまです",
        "連絡くだささい",
        "連絡",
        "連絡ください明日",
    ] {
        let DraftOutput {
            text,
            confidence: score,
            alternatives,
        } = rt.greedy_with_draft(&repair, draft, 24).unwrap();
        assert_eq!(text, expected, "draft {draft}");
        assert!(
            (score.mean_logp - lp.mean_logp).abs() < 0.01,
            "draft {draft}: {score:?} vs {lp:?}"
        );
        assert_eq!(score.change_logp.is_none(), draft == expected);
        assert_eq!(alternatives.len(), expected_alternatives.len(), "draft {draft}");
        for (&(offset, token, gap), &(o, t, g)) in alternatives.iter().zip(&expected_alternatives) {
            assert_eq!((offset, token), (o, t), "draft {draft} changed a ranking alternative");
            assert!((gap - g).abs() < 0.01, "draft {draft} changed gap from {g} to {gap}");
        }
        assert_eq!(rt.cached_prefix, normal);
    }
    let pair = [
        rt.tokenize(&expected, false, false).unwrap(),
        rt.tokenize("連絡くだささい", false, false).unwrap(),
    ];
    let scores = rt
        .score_suffixes_against_prefix(&repair, &pair, false)
        .unwrap();
    assert!(scores[0] > scores[1]);
    assert_eq!(rt.cached_prefix, normal);
    assert!(rt.greedy_with_draft(&repair, &expected, 1).is_err());
    rt.set_deadline(Duration::ZERO);
    assert!(rt.greedy_with_draft(&repair, &expected, 24).is_err());
    rt.clear_deadline();
    let idx = rt.eval_prefix_cached(&normal).unwrap();
    let warm = greedy_token(rt.logits_slice(idx).unwrap());
    rt.clear_kv();
    let idx = rt.eval_prefix_cached(&normal).unwrap();
    assert_eq!(warm, greedy_token(rt.logits_slice(idx).unwrap()));
}
