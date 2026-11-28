//! Resident ONNX Runtime Cross-Encoder reranker (`japanese-reranker-tiny-v2` / `ModernBERT`)
//! and deterministic pure-Rust SentencePiece/Unigram tokenizer with byte fallback.
use crate::model::{
    apply_decision_policy, validate_model_scope, CancellationToken, DecisionConfig, DecisionTier,
    Reranker,
};
use crate::{Candidate, CandidateMetadata, EditKind, Request, SegmentChoice};
use serde_json::Value;
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::ptr;
use std::time::Duration;

const BOS_TOKEN_ID: i64 = 1;
const EOS_TOKEN_ID: i64 = 2;
const PAD_TOKEN_ID: i64 = 3;

#[derive(Clone, Copy)]
struct CompactTrieNode {
    edge_start: u32,
    edge_len: u32,
    token_id: i32,
    score: f64,
}

#[derive(Default)]
struct BuildTrieNode {
    children: Vec<(char, usize)>,
    token: Option<(i32, f64)>,
}

pub struct UnigramTokenizer {
    nodes: Vec<CompactTrieNode>,
    edges: Vec<(char, u32)>,
    byte_to_id: [i64; 256],
    unk_id: i64,
    unk_score: f64,
}

impl UnigramTokenizer {
    pub fn from_file(path: &Path) -> Result<Self, String> {
        let content = std::fs::read_to_string(path)
            .map_err(|e| format!("failed to read tokenizer.json: {e}"))?;
        let root: Value = serde_json::from_str(&content)
            .map_err(|e| format!("invalid tokenizer.json JSON: {e}"))?;

        let mut special_set = std::collections::HashSet::new();
        if let Some(added) = root.get("added_tokens").and_then(Value::as_array) {
            for item in added {
                if item.get("special").and_then(Value::as_bool) == Some(true) {
                    if let Some(tok) = item.get("content").and_then(Value::as_str) {
                        special_set.insert(tok.to_string());
                    }
                }
            }
        }

        let model = root
            .get("model")
            .ok_or("tokenizer.json missing model section")?;
        if model.get("type").and_then(Value::as_str) != Some("Unigram") {
            return Err("only Unigram tokenizer.json is supported".into());
        }
        let unk_id = model.get("unk_id").and_then(Value::as_i64).unwrap_or(0);
        let vocab = model
            .get("vocab")
            .and_then(Value::as_array)
            .ok_or("tokenizer.json missing vocab array")?;

        // Build temporary trie using compact child lists, then flatten into two contiguous arrays
        // (zero per-node HashMap heap allocations, cutting tokenizer RSS by ~25-35 MiB).
        let mut build = vec![BuildTrieNode::default()];
        let mut root_children: HashMap<char, usize> = HashMap::new();
        let mut byte_to_id = [unk_id; 256];
        let mut min_score = 0.0_f64;

        for (idx, entry) in vocab.iter().enumerate() {
            let arr = entry.as_array().ok_or("invalid vocab entry")?;
            let piece = arr.first().and_then(Value::as_str).ok_or("missing piece")?;
            let score = arr.get(1).and_then(Value::as_f64).unwrap_or(0.0);
            let id = idx as i64;

            if piece.len() == 6 && piece.starts_with("<0x") && piece.ends_with('>') {
                if let Ok(b) = u8::from_str_radix(&piece[3..5], 16) {
                    byte_to_id[b as usize] = id;
                    continue;
                }
            }
            if special_set.contains(piece) {
                continue;
            }
            if score < min_score {
                min_score = score;
            }
            let mut cur = 0usize;
            for ch in piece.chars() {
                let next_idx = if cur == 0 {
                    if let Some(&existing) = root_children.get(&ch) {
                        existing
                    } else {
                        let new_idx = build.len();
                        build.push(BuildTrieNode::default());
                        root_children.insert(ch, new_idx);
                        new_idx
                    }
                } else if let Some(&(_, existing)) =
                    build[cur].children.iter().find(|&&(c, _)| c == ch)
                {
                    existing
                } else {
                    let new_idx = build.len();
                    build.push(BuildTrieNode::default());
                    build[cur].children.push((ch, new_idx));
                    new_idx
                };
                cur = next_idx;
            }
            build[cur].token = Some((id as i32, score));
        }
        build[0].children = root_children.into_iter().collect();

        let total_edges: usize = build.iter().map(|n| n.children.len()).sum();
        let mut nodes = Vec::with_capacity(build.len());
        let mut edges = Vec::with_capacity(total_edges);
        for mut bnode in build {
            bnode.children.sort_unstable_by_key(|&(c, _)| c);
            let edge_start = edges.len() as u32;
            let edge_len = bnode.children.len() as u32;
            for (c, child_idx) in bnode.children {
                edges.push((c, child_idx as u32));
            }
            let (token_id, score) = bnode.token.unwrap_or((-1, 0.0));
            nodes.push(CompactTrieNode {
                edge_start,
                edge_len,
                token_id,
                score,
            });
        }

        drop(root);
        drop(content);
        trim_process_heap();

        Ok(Self {
            nodes,
            edges,
            byte_to_id,
            unk_id,
            unk_score: min_score - 10.0,
        })
    }

    #[inline]
    fn find_child(&self, node_idx: usize, ch: char) -> Option<usize> {
        let node = self.nodes[node_idx];
        let start = node.edge_start as usize;
        let len = node.edge_len as usize;
        let slice = &self.edges[start..start + len];
        if len <= 8 {
            slice
                .iter()
                .find(|&&(c, _)| c == ch)
                .map(|&(_, idx)| idx as usize)
        } else {
            slice
                .binary_search_by_key(&ch, |&(c, _)| c)
                .ok()
                .map(|i| slice[i].1 as usize)
        }
    }

    pub fn encode_single(&self, text: &str) -> Vec<i64> {
        if text.is_empty() {
            return Vec::new();
        }
        let replaced = text.replace(' ', "▁");
        let chars: Vec<char> = replaced.chars().collect();
        let n = chars.len();
        let mut best_score = vec![f64::NEG_INFINITY; n + 1];
        let mut best_prev = vec![0usize; n + 1];
        let mut best_token: Vec<Option<i64>> = vec![None; n + 1];
        best_score[0] = 0.0;

        for i in 0..n {
            let base = best_score[i];
            if !base.is_finite() {
                continue;
            }
            let mut has_single_char = false;
            let mut cur = 0usize;
            for j in (i + 1)..=n {
                let ch = chars[j - 1];
                let Some(next_node) = self.find_child(cur, ch) else {
                    break;
                };
                cur = next_node;
                let node = self.nodes[cur];
                if node.token_id >= 0 {
                    if j == i + 1 {
                        has_single_char = true;
                    }
                    let cand = base + node.score;
                    if cand > best_score[j] {
                        best_score[j] = cand;
                        best_prev[j] = i;
                        best_token[j] = Some(i64::from(node.token_id));
                    }
                }
            }
            if !has_single_char {
                let cand = base + self.unk_score;
                if cand > best_score[i + 1] {
                    best_score[i + 1] = cand;
                    best_prev[i + 1] = i;
                    best_token[i + 1] = None;
                }
            }
        }

        let mut spans = Vec::new();
        let mut cur = n;
        while cur > 0 {
            let prev = best_prev[cur];
            spans.push((prev, cur, best_token[cur]));
            cur = prev;
        }
        spans.reverse();

        let mut ids = Vec::with_capacity(spans.len());
        for (start, end, tok) in spans {
            if let Some(id) = tok {
                ids.push(id);
            } else {
                let mut buf = [0u8; 4];
                for &ch in &chars[start..end] {
                    let s = ch.encode_utf8(&mut buf);
                    for &b in s.as_bytes() {
                        let bid = self.byte_to_id[b as usize];
                        ids.push(if bid >= 0 { bid } else { self.unk_id });
                    }
                }
            }
        }
        ids
    }

    /// Encode `(query, passage)` as `<s> query </s> <s> passage </s>` with left-truncation
    /// on `query` if the total token length exceeds `max_tokens`.
    pub fn encode_pair(&self, query: &str, passage: &str, max_tokens: usize) -> Vec<i64> {
        let max_tokens = max_tokens.max(8);
        let mut q_ids = self.encode_single(query);
        let mut p_ids = self.encode_single(passage);
        // 4 special tokens: <s> ... </s> <s> ... </s>
        let budget = max_tokens.saturating_sub(4);
        if q_ids.len() + p_ids.len() > budget {
            let p_keep = p_ids.len().min(budget * 3 / 4).max(1.min(budget));
            if p_ids.len() > p_keep {
                p_ids.truncate(p_keep);
            }
            let q_budget = budget.saturating_sub(p_ids.len());
            if q_ids.len() > q_budget {
                // Keep the tail of the query (recent context + reading).
                let drop_count = q_ids.len() - q_budget;
                q_ids.drain(0..drop_count);
            }
        }
        let mut out = Vec::with_capacity(q_ids.len() + p_ids.len() + 4);
        out.push(BOS_TOKEN_ID);
        out.extend_from_slice(&q_ids);
        out.push(EOS_TOKEN_ID);
        out.push(BOS_TOKEN_ID);
        out.extend_from_slice(&p_ids);
        out.push(EOS_TOKEN_ID);
        out
    }
}

pub fn format_reranker_pair(
    request: &Request,
    candidate: &Candidate,
    meta: Option<&CandidateMetadata>,
) -> (String, String) {
    let orig_reading = meta
        .map(|m| m.original_reading.as_str())
        .unwrap_or(request.reading.as_str());
    let cand_reading = meta
        .map(|m| m.candidate_reading.as_str())
        .unwrap_or(orig_reading);
    let edit_kind = meta.map(|m| m.edit_kind).unwrap_or(EditKind::Exact);

    let ctx_chars: Vec<char> = request.context.chars().collect();
    let ctx_tail: String = if ctx_chars.len() > 48 {
        ctx_chars[ctx_chars.len() - 48..].iter().collect()
    } else {
        request.context.clone()
    };
    let ctx_short: String = if ctx_chars.len() > 28 {
        ctx_chars[ctx_chars.len() - 28..].iter().collect()
    } else {
        request.context.clone()
    };

    let query = if ctx_tail.is_empty() {
        format!("[読み: {orig_reading}]")
    } else {
        format!("{ctx_tail} [読み: {orig_reading}]")
    };
    let passage = format!(
        "{}{} [読み: {} / 編集: {}]",
        ctx_short,
        candidate.text,
        cand_reading,
        edit_kind.as_str()
    );
    (query, passage)
}

pub fn format_diff_reranker_pair(
    request: &Request,
    candidate: &Candidate,
    meta: Option<&CandidateMetadata>,
    baseline: &str,
) -> (String, String) {
    let (query, _) = format_reranker_pair(request, candidate, meta);
    let original: Vec<char> = baseline.chars().collect();
    let changed: Vec<char> = candidate.text.chars().collect();
    let prefix = original
        .iter()
        .zip(&changed)
        .take_while(|(a, b)| a == b)
        .count();
    let suffix = original[prefix..]
        .iter()
        .rev()
        .zip(changed[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let rank = u64::from(meta.and_then(|m| m.mozc_rank).unwrap_or(0)) + 1;
    let detail = if baseline == candidate.text {
        format!("{} [順位:{rank} / 基準そのまま]", candidate.text)
    } else {
        let before: String = original[prefix..original.len() - suffix].iter().collect();
        let after: String = changed[prefix..changed.len() - suffix].iter().collect();
        let head: String = changed[..prefix].iter().collect();
        let tail: String = changed[changed.len() - suffix..].iter().collect();
        format!("{head}《{after}》{tail} [順位:{rank} / 差分:{before}→{after}]")
    };
    let context: String = request
        .context
        .chars()
        .rev()
        .take(28)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let reading = meta.map_or(request.reading.as_str(), |m| &m.candidate_reading);
    let edit = meta.map_or(EditKind::Exact, |m| m.edit_kind).as_str();
    (
        format!("{query} [基準: {baseline}]"),
        format!("{context}{detail} [読み: {reading} / 編集: {edit}]"),
    )
}

/// Planned bidirectional input with native-rank provenance, rather than menu position.
pub fn format_plan_reranker_pair(
    request: &Request,
    candidate: &Candidate,
    meta: Option<&CandidateMetadata>,
    baseline: &str,
) -> (String, String) {
    let (left, right) = request
        .context
        .split_once(" ||| ")
        .unwrap_or((&request.context, ""));
    let left_tail: String = left
        .chars()
        .rev()
        .take(48)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    let right_head: String = right.chars().take(48).collect();
    let mut plain = request.clone();
    plain.context.clear();
    let (_, detail) = format_diff_reranker_pair(&plain, candidate, meta, baseline);
    let rank = meta
        .and_then(|m| m.mozc_rank)
        .map(|r| (u64::from(r) + 1).to_string())
        .unwrap_or_else(|| "不明".into());
    let detail = if meta.and_then(|m| m.mozc_rank).is_none() {
        detail.replacen("順位:1", &format!("順位:{rank}"), 1)
    } else {
        detail
    };
    let reading = meta.map_or(request.reading.as_str(), |m| m.original_reading.as_str());
    (
        format!("読み: {reading} / 左文脈: {left_tail} / 右文脈: {right_head} / 基準: {baseline}"),
        format!("{left_tail} | {detail} | {right_head}"),
    )
}

// --- Dynamic ONNX Runtime C API Bridge ---

type OrtStatusPtr = *mut c_void;
type OrtEnvPtr = *mut c_void;
type OrtSessionOptionsPtr = *mut c_void;
type OrtSessionPtr = *mut c_void;
type OrtMemoryInfoPtr = *mut c_void;
type OrtValuePtr = *mut c_void;
type OrtRunOptionsPtr = *const c_void;

#[repr(C)]
struct OrtApiBase {
    get_api: unsafe extern "C" fn(version: u32) -> *const *const c_void,
    get_version_string: unsafe extern "C" fn() -> *const c_char,
}

// OrtApi function table indices (frozen across ORT 1.x):
const IDX_GET_ERROR_MESSAGE: usize = 2;
const IDX_CREATE_ENV: usize = 3;
const IDX_DISABLE_TELEMETRY_EVENTS: usize = 6;
const IDX_CREATE_SESSION: usize = 7;
const IDX_RUN: usize = 9;
const IDX_CREATE_SESSION_OPTIONS: usize = 10;
const IDX_DISABLE_MEM_PATTERN: usize = 17;
const IDX_DISABLE_CPU_MEM_ARENA: usize = 19;
const IDX_SET_SESSION_GRAPH_OPT_LEVEL: usize = 23;
const IDX_SET_INTRA_OP_NUM_THREADS: usize = 24;
const IDX_SET_INTER_OP_NUM_THREADS: usize = 25;
const IDX_CREATE_TENSOR_WITH_DATA: usize = 49;
const IDX_GET_TENSOR_MUTABLE_DATA: usize = 51;
const IDX_CREATE_CPU_MEMORY_INFO: usize = 69;
const IDX_RELEASE_ENV: usize = 92;
const IDX_RELEASE_STATUS: usize = 93;
const IDX_RELEASE_MEMORY_INFO: usize = 94;
const IDX_RELEASE_SESSION: usize = 95;
const IDX_RELEASE_VALUE: usize = 96;
const IDX_RELEASE_SESSION_OPTIONS: usize = 100;
const IDX_ADD_SESSION_CONFIG_ENTRY: usize = 130;

const ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT: c_int = 1;
const ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64: c_int = 7;
const ORT_LOGGING_LEVEL_WARNING: c_int = 2;
const ORT_ENABLE_ALL: c_int = 99;
const ORT_ARENA_ALLOCATOR: c_int = 0;
const ORT_MEM_TYPE_DEFAULT: c_int = 0;

struct OrtRuntime {
    _lib_handle: *mut c_void,
    api_table: *const *const c_void,
    env: OrtEnvPtr,
    session: OrtSessionPtr,
    memory_info: OrtMemoryInfoPtr,
}

unsafe impl Send for OrtRuntime {}

#[cfg(unix)]
unsafe fn ort_dlopen(path: &Path) -> *mut c_void {
    if let Ok(c_path) = CString::new(path.to_string_lossy().as_bytes()) {
        libc::dlopen(c_path.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL)
    } else {
        ptr::null_mut()
    }
}

#[cfg(unix)]
unsafe fn ort_dlsym(handle: *mut c_void, name: &CStr) -> *mut c_void {
    libc::dlsym(handle, name.as_ptr())
}

#[cfg(unix)]
unsafe fn ort_dlclose(handle: *mut c_void) {
    libc::dlclose(handle);
}

#[cfg(windows)]
extern "system" {
    fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
    fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const c_char) -> *mut c_void;
    fn FreeLibrary(h_lib_module: *mut c_void) -> c_int;
}

#[cfg(windows)]
unsafe fn ort_dlopen(path: &Path) -> *mut c_void {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    LoadLibraryW(wide.as_ptr())
}

#[cfg(windows)]
unsafe fn ort_dlsym(handle: *mut c_void, name: &CStr) -> *mut c_void {
    GetProcAddress(handle, name.as_ptr())
}

#[cfg(windows)]
unsafe fn ort_dlclose(handle: *mut c_void) {
    let _ = FreeLibrary(handle);
}

impl OrtRuntime {
    fn resolve_dylib_candidates(explicit: Option<&Path>) -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Some(p) = explicit {
            out.push(p.to_path_buf());
        }
        if let Ok(env_p) = std::env::var("ORT_DYLIB_PATH") {
            if !env_p.is_empty() {
                out.push(PathBuf::from(env_p));
            }
        }
        out.push(PathBuf::from(
            ".experiments/venv/lib/python3.14/site-packages/onnxruntime/capi/libonnxruntime.so.1.32.0",
        ));
        out.push(PathBuf::from(
            ".experiments/venv/lib/python3.14/site-packages/onnxruntime/capi/libonnxruntime.so",
        ));
        out.push(PathBuf::from("libonnxruntime.so"));
        out.push(PathBuf::from("libonnxruntime.so.1"));
        out
    }

    unsafe fn check_status(&self, status: OrtStatusPtr) -> Result<(), String> {
        if status.is_null() {
            return Ok(());
        }
        let get_msg: unsafe extern "C" fn(OrtStatusPtr) -> *const c_char =
            std::mem::transmute(*self.api_table.add(IDX_GET_ERROR_MESSAGE));
        let release_status: unsafe extern "C" fn(OrtStatusPtr) =
            std::mem::transmute(*self.api_table.add(IDX_RELEASE_STATUS));
        let msg_ptr = get_msg(status);
        let msg = if msg_ptr.is_null() {
            "unknown ORT error".to_string()
        } else {
            CStr::from_ptr(msg_ptr).to_string_lossy().into_owned()
        };
        release_status(status);
        Err(format!("ONNX Runtime error: {msg}"))
    }

    fn new(
        model_path: &Path,
        dylib_path: Option<&Path>,
        intra_threads: i32,
    ) -> Result<Self, String> {
        if !model_path.is_file() {
            return Err(format!(
                "ONNX model file not found: {}",
                model_path.display()
            ));
        }
        let model_canon = model_path.canonicalize().map_err(|e| e.to_string())?;
        #[cfg(not(windows))]
        let model_cstr = CString::new(model_canon.to_string_lossy().as_bytes())
            .map_err(|_| "invalid model path")?;
        #[cfg(windows)]
        let model_wide: Vec<u16> = {
            use std::os::windows::ffi::OsStrExt;
            let raw = model_canon.to_string_lossy();
            let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
            std::ffi::OsStr::new(stripped)
                .encode_wide()
                .chain(Some(0))
                .collect()
        };

        let candidates = Self::resolve_dylib_candidates(dylib_path);
        let mut handle = ptr::null_mut();
        for cand in &candidates {
            let h = unsafe { ort_dlopen(cand) };
            if !h.is_null() {
                handle = h;
                break;
            }
        }
        if handle.is_null() {
            return Err("could not load ONNX Runtime shared library; set ORT_DYLIB_PATH".into());
        }

        unsafe {
            let sym_name = CString::new("OrtGetApiBase").unwrap();
            let sym = ort_dlsym(handle, &sym_name);
            if sym.is_null() {
                ort_dlclose(handle);
                return Err("OrtGetApiBase symbol missing in ONNX Runtime".into());
            }
            let get_api_base: unsafe extern "C" fn() -> *const OrtApiBase =
                std::mem::transmute(sym);
            let base = get_api_base();
            if base.is_null() {
                ort_dlclose(handle);
                return Err("OrtGetApiBase returned null".into());
            }
            let mut api_table = ptr::null();
            for ver in (14..=20).rev() {
                let ptr = ((*base).get_api)(ver);
                if !ptr.is_null() {
                    api_table = ptr;
                    break;
                }
            }
            if api_table.is_null() {
                ort_dlclose(handle);
                return Err("OrtGetApiBase->GetApi returned null".into());
            }

            let mut runtime = Self {
                _lib_handle: handle,
                api_table,
                env: ptr::null_mut(),
                session: ptr::null_mut(),
                memory_info: ptr::null_mut(),
            };

            let create_env: unsafe extern "C" fn(
                c_int,
                *const c_char,
                *mut OrtEnvPtr,
            ) -> OrtStatusPtr = std::mem::transmute(*api_table.add(IDX_CREATE_ENV));
            let log_id = CString::new("kaeru_onnx").unwrap();
            let env_status =
                create_env(ORT_LOGGING_LEVEL_WARNING, log_id.as_ptr(), &mut runtime.env);
            runtime.check_status(env_status)?;

            let create_opts: unsafe extern "C" fn(*mut OrtSessionOptionsPtr) -> OrtStatusPtr =
                std::mem::transmute(*api_table.add(IDX_CREATE_SESSION_OPTIONS));
            let set_opt_level: unsafe extern "C" fn(OrtSessionOptionsPtr, c_int) -> OrtStatusPtr =
                std::mem::transmute(*api_table.add(IDX_SET_SESSION_GRAPH_OPT_LEVEL));
            let set_intra: unsafe extern "C" fn(OrtSessionOptionsPtr, c_int) -> OrtStatusPtr =
                std::mem::transmute(*api_table.add(IDX_SET_INTRA_OP_NUM_THREADS));
            let set_inter: unsafe extern "C" fn(OrtSessionOptionsPtr, c_int) -> OrtStatusPtr =
                std::mem::transmute(*api_table.add(IDX_SET_INTER_OP_NUM_THREADS));
            #[cfg(not(windows))]
            let create_session: unsafe extern "C" fn(
                OrtEnvPtr,
                *const c_char,
                OrtSessionOptionsPtr,
                *mut OrtSessionPtr,
            ) -> OrtStatusPtr = std::mem::transmute(*api_table.add(IDX_CREATE_SESSION));
            #[cfg(windows)]
            let create_session: unsafe extern "C" fn(
                OrtEnvPtr,
                *const u16,
                OrtSessionOptionsPtr,
                *mut OrtSessionPtr,
            ) -> OrtStatusPtr = std::mem::transmute(*api_table.add(IDX_CREATE_SESSION));
            let release_opts: unsafe extern "C" fn(OrtSessionOptionsPtr) =
                std::mem::transmute(*api_table.add(IDX_RELEASE_SESSION_OPTIONS));

            let mut opts: OrtSessionOptionsPtr = ptr::null_mut();
            let opts_status = create_opts(&mut opts);
            runtime.check_status(opts_status)?;
            let setup_res = (|| -> Result<(), String> {
                runtime.check_status(set_opt_level(opts, ORT_ENABLE_ALL))?;
                runtime.check_status(set_intra(opts, intra_threads.max(1)))?;
                runtime.check_status(set_inter(opts, 1))?;
                #[cfg(not(windows))]
                let sess_status =
                    create_session(runtime.env, model_cstr.as_ptr(), opts, &mut runtime.session);
                #[cfg(windows)]
                let sess_status =
                    create_session(runtime.env, model_wide.as_ptr(), opts, &mut runtime.session);
                runtime.check_status(sess_status)
            })();
            release_opts(opts);
            setup_res?;

            let create_mem: unsafe extern "C" fn(
                c_int,
                c_int,
                *mut OrtMemoryInfoPtr,
            ) -> OrtStatusPtr = std::mem::transmute(*api_table.add(IDX_CREATE_CPU_MEMORY_INFO));
            let mem_status = create_mem(
                ORT_ARENA_ALLOCATOR,
                ORT_MEM_TYPE_DEFAULT,
                &mut runtime.memory_info,
            );
            runtime.check_status(mem_status)?;

            Ok(runtime)
        }
    }

    fn run_batch(
        &mut self,
        input_ids: &mut [i64],
        attention_mask: &mut [i64],
        batch_size: usize,
        seq_len: usize,
    ) -> Result<Vec<f32>, String> {
        if batch_size == 0 || seq_len == 0 {
            return Ok(Vec::new());
        }
        let expected = batch_size
            .checked_mul(seq_len)
            .ok_or("batch tensor size overflow")?;
        if input_ids.len() != expected || attention_mask.len() != expected {
            return Err("input tensor length mismatch".into());
        }

        unsafe {
            let create_tensor: unsafe extern "C" fn(
                OrtMemoryInfoPtr,
                *mut c_void,
                usize,
                *const i64,
                usize,
                c_int,
                *mut OrtValuePtr,
            ) -> OrtStatusPtr =
                std::mem::transmute(*self.api_table.add(IDX_CREATE_TENSOR_WITH_DATA));
            let run_fn: unsafe extern "C" fn(
                OrtSessionPtr,
                OrtRunOptionsPtr,
                *const *const c_char,
                *const OrtValuePtr,
                usize,
                *const *const c_char,
                usize,
                *mut OrtValuePtr,
            ) -> OrtStatusPtr = std::mem::transmute(*self.api_table.add(IDX_RUN));
            let get_data: unsafe extern "C" fn(OrtValuePtr, *mut *mut c_void) -> OrtStatusPtr =
                std::mem::transmute(*self.api_table.add(IDX_GET_TENSOR_MUTABLE_DATA));
            let release_val: unsafe extern "C" fn(OrtValuePtr) =
                std::mem::transmute(*self.api_table.add(IDX_RELEASE_VALUE));

            let shape = [batch_size as i64, seq_len as i64];
            let byte_len = expected * std::mem::size_of::<i64>();

            let mut ids_val: OrtValuePtr = ptr::null_mut();
            self.check_status(create_tensor(
                self.memory_info,
                input_ids.as_mut_ptr() as *mut c_void,
                byte_len,
                shape.as_ptr(),
                shape.len(),
                ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                &mut ids_val,
            ))?;

            let mut mask_val: OrtValuePtr = ptr::null_mut();
            if let Err(e) = self.check_status(create_tensor(
                self.memory_info,
                attention_mask.as_mut_ptr() as *mut c_void,
                byte_len,
                shape.as_ptr(),
                shape.len(),
                ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                &mut mask_val,
            )) {
                release_val(ids_val);
                return Err(e);
            }

            let in_name0 = CString::new("input_ids").unwrap();
            let in_name1 = CString::new("attention_mask").unwrap();
            let out_name0 = CString::new("logits").unwrap();
            let input_names = [in_name0.as_ptr(), in_name1.as_ptr()];
            let input_vals = [ids_val, mask_val];
            let output_names = [out_name0.as_ptr()];
            let mut out_val: OrtValuePtr = ptr::null_mut();

            let run_status = run_fn(
                self.session,
                ptr::null(),
                input_names.as_ptr(),
                input_vals.as_ptr(),
                input_vals.len(),
                output_names.as_ptr(),
                output_names.len(),
                &mut out_val,
            );
            release_val(ids_val);
            release_val(mask_val);
            self.check_status(run_status)?;

            let mut raw_ptr: *mut c_void = ptr::null_mut();
            if let Err(e) = self.check_status(get_data(out_val, &mut raw_ptr)) {
                release_val(out_val);
                return Err(e);
            }
            let logits_slice = std::slice::from_raw_parts(raw_ptr as *const f32, batch_size);
            let logits = logits_slice.to_vec();
            release_val(out_val);
            Ok(logits)
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_shared_decision(
        &mut self,
        prefix_ids: &mut [i64],
        prefix_mask: &mut [i64],
        candidate_ids: &mut [i64],
        candidate_mask: &mut [i64],
        features: &mut [f32],
        num_candidates: usize,
        cand_seq_len: usize,
        feature_dim: usize,
        baseline_index: i64,
    ) -> Result<Vec<f32>, String> {
        let prefix_len = prefix_ids.len();
        if prefix_mask.len() != prefix_len
            || candidate_ids.len() != num_candidates * cand_seq_len
            || candidate_mask.len() != num_candidates * cand_seq_len
            || features.len() != num_candidates * feature_dim
        {
            return Err("mismatched shared-decision ONNX tensor dimensions".into());
        }
        unsafe {
            let create_tensor: unsafe extern "C" fn(
                OrtMemoryInfoPtr,
                *mut c_void,
                usize,
                *const i64,
                usize,
                c_int,
                *mut OrtValuePtr,
            ) -> OrtStatusPtr =
                std::mem::transmute(*self.api_table.add(IDX_CREATE_TENSOR_WITH_DATA));
            let run_fn: unsafe extern "C" fn(
                OrtSessionPtr,
                OrtRunOptionsPtr,
                *const *const c_char,
                *const OrtValuePtr,
                usize,
                *const *const c_char,
                usize,
                *mut OrtValuePtr,
            ) -> OrtStatusPtr = std::mem::transmute(*self.api_table.add(IDX_RUN));
            let get_data: unsafe extern "C" fn(OrtValuePtr, *mut *mut c_void) -> OrtStatusPtr =
                std::mem::transmute(*self.api_table.add(IDX_GET_TENSOR_MUTABLE_DATA));
            let release_val: unsafe extern "C" fn(OrtValuePtr) =
                std::mem::transmute(*self.api_table.add(IDX_RELEASE_VALUE));

            let prefix_shape = [1_i64, prefix_len as i64];
            let cand_shape = [num_candidates as i64, cand_seq_len as i64];
            let feat_shape = [num_candidates as i64, feature_dim as i64];
            let mut base_scalar = baseline_index;

            let mut vals: [OrtValuePtr; 6] = [ptr::null_mut(); 6];
            let release_all = |vs: &[OrtValuePtr; 6]| {
                for &v in vs {
                    if !v.is_null() {
                        release_val(v);
                    }
                }
            };

            let make_i64 = |data: *mut i64, len: usize, shape: &[i64], out: &mut OrtValuePtr| {
                self.check_status(create_tensor(
                    self.memory_info,
                    data as *mut c_void,
                    len * std::mem::size_of::<i64>(),
                    shape.as_ptr(),
                    shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                    out,
                ))
            };

            let build_res = (|| -> Result<(), String> {
                make_i64(
                    prefix_ids.as_mut_ptr(),
                    prefix_ids.len(),
                    &prefix_shape,
                    &mut vals[0],
                )?;
                make_i64(
                    prefix_mask.as_mut_ptr(),
                    prefix_mask.len(),
                    &prefix_shape,
                    &mut vals[1],
                )?;
                make_i64(
                    candidate_ids.as_mut_ptr(),
                    candidate_ids.len(),
                    &cand_shape,
                    &mut vals[2],
                )?;
                make_i64(
                    candidate_mask.as_mut_ptr(),
                    candidate_mask.len(),
                    &cand_shape,
                    &mut vals[3],
                )?;
                self.check_status(create_tensor(
                    self.memory_info,
                    features.as_mut_ptr() as *mut c_void,
                    std::mem::size_of_val(features),
                    feat_shape.as_ptr(),
                    feat_shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                    &mut vals[4],
                ))?;
                self.check_status(create_tensor(
                    self.memory_info,
                    (&mut base_scalar as *mut i64) as *mut c_void,
                    std::mem::size_of::<i64>(),
                    ptr::null(),
                    0,
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                    &mut vals[5],
                ))?;
                Ok(())
            })();
            if let Err(e) = build_res {
                release_all(&vals);
                return Err(e);
            }

            let in_names_c = [
                CString::new("prefix_ids").unwrap(),
                CString::new("prefix_mask").unwrap(),
                CString::new("candidate_ids").unwrap(),
                CString::new("candidate_mask").unwrap(),
                CString::new("features").unwrap(),
                CString::new("baseline_index").unwrap(),
            ];
            let input_names: [*const c_char; 6] = [
                in_names_c[0].as_ptr(),
                in_names_c[1].as_ptr(),
                in_names_c[2].as_ptr(),
                in_names_c[3].as_ptr(),
                in_names_c[4].as_ptr(),
                in_names_c[5].as_ptr(),
            ];
            let out_name0 = CString::new("logits").unwrap();
            let output_names = [out_name0.as_ptr()];
            let mut out_val: OrtValuePtr = ptr::null_mut();

            let run_status = run_fn(
                self.session,
                ptr::null(),
                input_names.as_ptr(),
                vals.as_ptr(),
                vals.len(),
                output_names.as_ptr(),
                output_names.len(),
                &mut out_val,
            );
            release_all(&vals);
            self.check_status(run_status)?;

            let mut raw_ptr: *mut c_void = ptr::null_mut();
            if let Err(e) = self.check_status(get_data(out_val, &mut raw_ptr)) {
                release_val(out_val);
                return Err(e);
            }
            // Output `logits` has length num_candidates + 1 (last element is absence logit).
            let logits_slice =
                std::slice::from_raw_parts(raw_ptr as *const f32, num_candidates + 1);
            let logits = logits_slice.to_vec();
            release_val(out_val);
            Ok(logits)
        }
    }

    fn run_prefix_encoder(
        &self,
        prefix_ids: &mut [i64],
        prefix_mask: &mut [i64],
        dims: PrefixKvDims,
    ) -> Result<CachedPrefixKv, String> {
        let prefix_len = prefix_ids.len();
        if prefix_len == 0 || prefix_mask.len() != prefix_len {
            return Err("invalid prefix input lengths".into());
        }
        unsafe {
            let create_tensor: unsafe extern "C" fn(
                OrtMemoryInfoPtr,
                *mut c_void,
                usize,
                *const i64,
                usize,
                c_int,
                *mut OrtValuePtr,
            ) -> OrtStatusPtr =
                std::mem::transmute(*self.api_table.add(IDX_CREATE_TENSOR_WITH_DATA));
            let run_fn: unsafe extern "C" fn(
                OrtSessionPtr,
                OrtRunOptionsPtr,
                *const *const c_char,
                *const OrtValuePtr,
                usize,
                *const *const c_char,
                usize,
                *mut OrtValuePtr,
            ) -> OrtStatusPtr = std::mem::transmute(*self.api_table.add(IDX_RUN));
            let get_data: unsafe extern "C" fn(OrtValuePtr, *mut *mut c_void) -> OrtStatusPtr =
                std::mem::transmute(*self.api_table.add(IDX_GET_TENSOR_MUTABLE_DATA));
            let release_val: unsafe extern "C" fn(OrtValuePtr) =
                std::mem::transmute(*self.api_table.add(IDX_RELEASE_VALUE));

            let shape = [1_i64, prefix_len as i64];
            let mut vals: [OrtValuePtr; 2] = [ptr::null_mut(); 2];
            let build_res = (|| -> Result<(), String> {
                self.check_status(create_tensor(
                    self.memory_info,
                    prefix_ids.as_mut_ptr() as *mut c_void,
                    std::mem::size_of_val(prefix_ids),
                    shape.as_ptr(),
                    shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                    &mut vals[0],
                ))?;
                self.check_status(create_tensor(
                    self.memory_info,
                    prefix_mask.as_mut_ptr() as *mut c_void,
                    std::mem::size_of_val(prefix_mask),
                    shape.as_ptr(),
                    shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                    &mut vals[1],
                ))?;
                Ok(())
            })();
            if let Err(e) = build_res {
                for &v in &vals {
                    if !v.is_null() {
                        release_val(v);
                    }
                }
                return Err(e);
            }

            let in_c = [
                CString::new("prefix_ids").unwrap(),
                CString::new("prefix_mask").unwrap(),
            ];
            let in_names = [in_c[0].as_ptr(), in_c[1].as_ptr()];
            let out_c = [
                CString::new("prefix_repr").unwrap(),
                CString::new("prefix_k").unwrap(),
                CString::new("prefix_v").unwrap(),
            ];
            let out_names = [out_c[0].as_ptr(), out_c[1].as_ptr(), out_c[2].as_ptr()];
            let mut outs: [OrtValuePtr; 3] = [ptr::null_mut(); 3];

            let status = run_fn(
                self.session,
                ptr::null(),
                in_names.as_ptr(),
                vals.as_ptr(),
                vals.len(),
                out_names.as_ptr(),
                out_names.len(),
                outs.as_mut_ptr(),
            );
            for &v in &vals {
                release_val(v);
            }
            if let Err(e) = self.check_status(status) {
                for &o in &outs {
                    if !o.is_null() {
                        release_val(o);
                    }
                }
                return Err(e);
            }

            let repr_len = dims.hidden_size;
            let kv_len = dims.num_layers * dims.num_heads * prefix_len * dims.head_dim;
            let extract = |val: OrtValuePtr, len: usize| -> Result<Vec<f32>, String> {
                let mut raw_ptr: *mut c_void = ptr::null_mut();
                self.check_status(get_data(val, &mut raw_ptr))?;
                Ok(std::slice::from_raw_parts(raw_ptr as *const f32, len).to_vec())
            };
            let res = (|| -> Result<CachedPrefixKv, String> {
                let prefix_repr = extract(outs[0], repr_len)?;
                let prefix_k = extract(outs[1], kv_len)?;
                let prefix_v = extract(outs[2], kv_len)?;
                Ok(CachedPrefixKv {
                    prefix_ids: prefix_ids.to_vec(),
                    prefix_len,
                    prefix_repr,
                    prefix_k,
                    prefix_v,
                })
            })();
            for &o in &outs {
                if !o.is_null() {
                    release_val(o);
                }
            }
            res
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn run_candidate_scorer(
        &self,
        prefix_mask: &mut [i64],
        cached: &mut CachedPrefixKv,
        dims: PrefixKvDims,
        candidate_ids: &mut [i64],
        candidate_mask: &mut [i64],
        features: &mut [f32],
        num_candidates: usize,
        cand_seq_len: usize,
        feature_dim: usize,
        baseline_index: i64,
    ) -> Result<Vec<f32>, String> {
        let prefix_len = cached.prefix_len;
        unsafe {
            let create_tensor: unsafe extern "C" fn(
                OrtMemoryInfoPtr,
                *mut c_void,
                usize,
                *const i64,
                usize,
                c_int,
                *mut OrtValuePtr,
            ) -> OrtStatusPtr =
                std::mem::transmute(*self.api_table.add(IDX_CREATE_TENSOR_WITH_DATA));
            let run_fn: unsafe extern "C" fn(
                OrtSessionPtr,
                OrtRunOptionsPtr,
                *const *const c_char,
                *const OrtValuePtr,
                usize,
                *const *const c_char,
                usize,
                *mut OrtValuePtr,
            ) -> OrtStatusPtr = std::mem::transmute(*self.api_table.add(IDX_RUN));
            let get_data: unsafe extern "C" fn(OrtValuePtr, *mut *mut c_void) -> OrtStatusPtr =
                std::mem::transmute(*self.api_table.add(IDX_GET_TENSOR_MUTABLE_DATA));
            let release_val: unsafe extern "C" fn(OrtValuePtr) =
                std::mem::transmute(*self.api_table.add(IDX_RELEASE_VALUE));

            let pmask_shape = [1_i64, prefix_len as i64];
            let repr_shape = [1_i64, dims.hidden_size as i64];
            let kv_shape = [
                dims.num_layers as i64,
                1_i64,
                dims.num_heads as i64,
                prefix_len as i64,
                dims.head_dim as i64,
            ];
            let cand_shape = [num_candidates as i64, cand_seq_len as i64];
            let feat_shape = [num_candidates as i64, feature_dim as i64];
            let mut base_scalar = baseline_index;

            let mut vals: [OrtValuePtr; 8] = [ptr::null_mut(); 8];
            let release_all = |vs: &[OrtValuePtr; 8]| {
                for &v in vs {
                    if !v.is_null() {
                        release_val(v);
                    }
                }
            };

            let build_res = (|| -> Result<(), String> {
                self.check_status(create_tensor(
                    self.memory_info,
                    prefix_mask.as_mut_ptr() as *mut c_void,
                    std::mem::size_of_val(prefix_mask),
                    pmask_shape.as_ptr(),
                    pmask_shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                    &mut vals[0],
                ))?;
                self.check_status(create_tensor(
                    self.memory_info,
                    cached.prefix_repr.as_mut_ptr() as *mut c_void,
                    std::mem::size_of_val(cached.prefix_repr.as_slice()),
                    repr_shape.as_ptr(),
                    repr_shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                    &mut vals[1],
                ))?;
                self.check_status(create_tensor(
                    self.memory_info,
                    cached.prefix_k.as_mut_ptr() as *mut c_void,
                    std::mem::size_of_val(cached.prefix_k.as_slice()),
                    kv_shape.as_ptr(),
                    kv_shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                    &mut vals[2],
                ))?;
                self.check_status(create_tensor(
                    self.memory_info,
                    cached.prefix_v.as_mut_ptr() as *mut c_void,
                    std::mem::size_of_val(cached.prefix_v.as_slice()),
                    kv_shape.as_ptr(),
                    kv_shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                    &mut vals[3],
                ))?;
                self.check_status(create_tensor(
                    self.memory_info,
                    candidate_ids.as_mut_ptr() as *mut c_void,
                    std::mem::size_of_val(candidate_ids),
                    cand_shape.as_ptr(),
                    cand_shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                    &mut vals[4],
                ))?;
                self.check_status(create_tensor(
                    self.memory_info,
                    candidate_mask.as_mut_ptr() as *mut c_void,
                    std::mem::size_of_val(candidate_mask),
                    cand_shape.as_ptr(),
                    cand_shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                    &mut vals[5],
                ))?;
                self.check_status(create_tensor(
                    self.memory_info,
                    features.as_mut_ptr() as *mut c_void,
                    std::mem::size_of_val(features),
                    feat_shape.as_ptr(),
                    feat_shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                    &mut vals[6],
                ))?;
                self.check_status(create_tensor(
                    self.memory_info,
                    (&mut base_scalar as *mut i64) as *mut c_void,
                    std::mem::size_of::<i64>(),
                    ptr::null(),
                    0,
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                    &mut vals[7],
                ))?;
                Ok(())
            })();
            if let Err(e) = build_res {
                release_all(&vals);
                return Err(e);
            }

            let in_c = [
                CString::new("prefix_mask").unwrap(),
                CString::new("prefix_repr").unwrap(),
                CString::new("prefix_k").unwrap(),
                CString::new("prefix_v").unwrap(),
                CString::new("candidate_ids").unwrap(),
                CString::new("candidate_mask").unwrap(),
                CString::new("features").unwrap(),
                CString::new("baseline_index").unwrap(),
            ];
            let in_names: [*const c_char; 8] = [
                in_c[0].as_ptr(),
                in_c[1].as_ptr(),
                in_c[2].as_ptr(),
                in_c[3].as_ptr(),
                in_c[4].as_ptr(),
                in_c[5].as_ptr(),
                in_c[6].as_ptr(),
                in_c[7].as_ptr(),
            ];
            let out_name0 = CString::new("logits").unwrap();
            let output_names = [out_name0.as_ptr()];
            let mut out_val: OrtValuePtr = ptr::null_mut();

            let status = run_fn(
                self.session,
                ptr::null(),
                in_names.as_ptr(),
                vals.as_ptr(),
                vals.len(),
                output_names.as_ptr(),
                output_names.len(),
                &mut out_val,
            );
            release_all(&vals);
            self.check_status(status)?;

            let mut raw_ptr: *mut c_void = ptr::null_mut();
            if let Err(e) = self.check_status(get_data(out_val, &mut raw_ptr)) {
                release_val(out_val);
                return Err(e);
            }
            let logits_slice =
                std::slice::from_raw_parts(raw_ptr as *const f32, num_candidates + 1);
            let logits = logits_slice.to_vec();
            release_val(out_val);
            Ok(logits)
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct PrefixKvDims {
    num_layers: usize,
    num_heads: usize,
    hidden_size: usize,
    head_dim: usize,
}

impl PrefixKvDims {
    fn from_config_file(path: &Path) -> Option<Self> {
        let bytes = std::fs::read(path).ok()?;
        let val: Value = serde_json::from_slice(&bytes).ok()?;
        let mut num_layers = val.get("num_hidden_layers")?.as_u64()? as usize;
        let dec_cfg_path = path.with_file_name("decision_config.json");
        if let Ok(dec_bytes) = std::fs::read(&dec_cfg_path) {
            if let Ok(dec_val) = serde_json::from_slice::<Value>(&dec_bytes) {
                if let Some(arr) = dec_val.get("candidate_layers").and_then(Value::as_array) {
                    if !arr.is_empty() {
                        num_layers = arr.len();
                    }
                }
            }
        }
        let num_heads = val.get("num_attention_heads")?.as_u64()? as usize;
        let hidden_size = val.get("hidden_size")?.as_u64()? as usize;
        if num_layers == 0
            || num_heads == 0
            || hidden_size == 0
            || !hidden_size.is_multiple_of(num_heads)
        {
            return None;
        }
        Some(Self {
            num_layers,
            num_heads,
            hidden_size,
            head_dim: hidden_size / num_heads,
        })
    }
}

struct CachedPrefixKv {
    prefix_ids: Vec<i64>,
    prefix_len: usize,
    prefix_repr: Vec<f32>,
    prefix_k: Vec<f32>,
    prefix_v: Vec<f32>,
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[inline]
fn trim_process_heap() {
    extern "C" {
        fn malloc_trim(pad: libc::size_t) -> libc::c_int;
    }
    unsafe {
        let _ = malloc_trim(0);
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
#[inline]
fn trim_process_heap() {}

#[inline]
pub(crate) fn f16_to_f32(bits: u16) -> f32 {
    let sign = u32::from(bits & 0x8000) << 16;
    let exp = u32::from((bits >> 10) & 0x1F);
    let frac = u32::from(bits & 0x03FF);
    if exp == 0 {
        if frac == 0 {
            f32::from_bits(sign)
        } else {
            let mut f = frac;
            let mut e: u32 = 127 - 14;
            while (f & 0x0400) == 0 {
                f <<= 1;
                e -= 1;
            }
            f &= 0x03FF;
            f32::from_bits(sign | (e << 23) | (f << 13))
        }
    } else if exp == 31 {
        f32::from_bits(sign | 0x7F80_0000 | (frac << 13))
    } else {
        f32::from_bits(sign | ((exp + 112) << 23) | (frac << 13))
    }
}

const EMB_HEADER_LEN: usize = 32;
const EMB_MAGIC: &[u8; 8] = b"KRUEMB01";
const EMB_DTYPE_FP16: u32 = 1;
const EMB_DTYPE_FP32: u32 = 2;

/// Read-only memory-mapped token embedding table (`embeddings.kaeru_emb`).
/// Only pages for token IDs actually seen during typing fault into resident RSS.
struct MmapEmbeddingTable {
    #[cfg(unix)]
    ptr: *const u8,
    #[cfg(unix)]
    byte_len: usize,
    #[cfg(not(unix))]
    data: Vec<u8>,
    vocab_size: usize,
    hidden_size: usize,
    dtype: u32,
}

unsafe impl Send for MmapEmbeddingTable {}
unsafe impl Sync for MmapEmbeddingTable {}

impl MmapEmbeddingTable {
    fn open(path: &Path) -> Result<Self, String> {
        let meta = std::fs::metadata(path)
            .map_err(|e| format!("failed to stat embedding file {}: {e}", path.display()))?;
        let byte_len = usize::try_from(meta.len()).map_err(|_| "embedding file too large")?;
        if byte_len < EMB_HEADER_LEN {
            return Err("embedding file truncated (missing header)".into());
        }

        #[cfg(unix)]
        let (ptr, slice) = {
            use std::os::unix::io::AsRawFd;
            let file = std::fs::File::open(path)
                .map_err(|e| format!("failed to open embedding file: {e}"))?;
            let mapped = unsafe {
                libc::mmap(
                    ptr::null_mut(),
                    byte_len,
                    libc::PROT_READ,
                    libc::MAP_SHARED,
                    file.as_raw_fd(),
                    0,
                )
            };
            if mapped == libc::MAP_FAILED {
                return Err("mmap failed for embedding file".into());
            }
            let p = mapped as *const u8;
            let s = unsafe { std::slice::from_raw_parts(p, byte_len) };
            (p, s)
        };

        #[cfg(not(unix))]
        let data = std::fs::read(path).map_err(|e| format!("failed to read embedding file: {e}"))?;
        #[cfg(not(unix))]
        let slice = data.as_slice();

        let parse_res = (|| -> Result<(usize, usize, u32), String> {
            if &slice[0..8] != EMB_MAGIC {
                return Err("invalid embedding file magic (expected KRUEMB01)".into());
            }
            let vocab_size = u32::from_le_bytes([slice[8], slice[9], slice[10], slice[11]]) as usize;
            let hidden_size =
                u32::from_le_bytes([slice[12], slice[13], slice[14], slice[15]]) as usize;
            let dtype = u32::from_le_bytes([slice[16], slice[17], slice[18], slice[19]]);
            let elem_bytes = match dtype {
                EMB_DTYPE_FP16 => 2usize,
                EMB_DTYPE_FP32 => 4usize,
                _ => return Err(format!("unsupported embedding dtype: {dtype}")),
            };
            let payload_bytes = vocab_size
                .checked_mul(hidden_size)
                .and_then(|n| n.checked_mul(elem_bytes))
                .ok_or("embedding table size overflow")?;
            let expected_len = EMB_HEADER_LEN
                .checked_add(payload_bytes)
                .ok_or("embedding file size overflow")?;
            if byte_len < expected_len || vocab_size == 0 || hidden_size == 0 {
                return Err(format!(
                    "embedding file size mismatch: got {byte_len}, expected >= {expected_len}"
                ));
            }
            Ok((vocab_size, hidden_size, dtype))
        })();

        match parse_res {
            Ok((vocab_size, hidden_size, dtype)) => Ok(Self {
                #[cfg(unix)]
                ptr,
                #[cfg(unix)]
                byte_len,
                #[cfg(not(unix))]
                data,
                vocab_size,
                hidden_size,
                dtype,
            }),
            Err(e) => {
                #[cfg(unix)]
                unsafe {
                    libc::munmap(ptr as *mut c_void, byte_len);
                }
                Err(e)
            }
        }
    }

    #[inline]
    fn bytes(&self) -> &[u8] {
        #[cfg(unix)]
        unsafe {
            std::slice::from_raw_parts(self.ptr, self.byte_len)
        }
        #[cfg(not(unix))]
        {
            &self.data
        }
    }

    fn lookup_into(&self, ids: &[i64], out: &mut Vec<f32>) {
        let d = self.hidden_size;
        let payload = &self.bytes()[EMB_HEADER_LEN..];
        out.clear();
        out.reserve(ids.len() * d);
        if self.dtype == EMB_DTYPE_FP16 {
            let row_bytes = d * 2;
            for &raw_id in ids {
                let id = usize::try_from(raw_id)
                    .ok()
                    .filter(|&i| i < self.vocab_size)
                    .unwrap_or(0);
                let row = &payload[id * row_bytes..(id + 1) * row_bytes];
                for &chunk in row.as_chunks::<2>().0 {
                    out.push(f16_to_f32(u16::from_le_bytes(chunk)));
                }
            }
        } else {
            let row_bytes = d * 4;
            for &raw_id in ids {
                let id = usize::try_from(raw_id)
                    .ok()
                    .filter(|&i| i < self.vocab_size)
                    .unwrap_or(0);
                let row = &payload[id * row_bytes..(id + 1) * row_bytes];
                for &chunk in row.as_chunks::<4>().0 {
                    out.push(f32::from_le_bytes(chunk));
                }
            }
        }
    }
}

#[cfg(unix)]
impl Drop for MmapEmbeddingTable {
    fn drop(&mut self) {
        if !self.ptr.is_null() && self.byte_len > 0 {
            unsafe {
                libc::munmap(self.ptr as *mut c_void, self.byte_len);
            }
        }
    }
}

/// Shared ONNX Runtime environment + memory info reused across backbone and head sessions.
struct SharedOrtEnv {
    _lib_handle: *mut c_void,
    api_table: *const *const c_void,
    env: OrtEnvPtr,
    memory_info: OrtMemoryInfoPtr,
}

unsafe impl Send for SharedOrtEnv {}

impl SharedOrtEnv {
    unsafe fn check_status(&self, status: OrtStatusPtr) -> Result<(), String> {
        if status.is_null() {
            return Ok(());
        }
        let get_msg: unsafe extern "C" fn(OrtStatusPtr) -> *const c_char =
            std::mem::transmute(*self.api_table.add(IDX_GET_ERROR_MESSAGE));
        let release_status: unsafe extern "C" fn(OrtStatusPtr) =
            std::mem::transmute(*self.api_table.add(IDX_RELEASE_STATUS));
        let msg_ptr = get_msg(status);
        let msg = if msg_ptr.is_null() {
            "unknown ORT error".to_string()
        } else {
            CStr::from_ptr(msg_ptr).to_string_lossy().into_owned()
        };
        release_status(status);
        Err(format!("ONNX Runtime error: {msg}"))
    }

    fn new(dylib_path: Option<&Path>) -> Result<Self, String> {
        let candidates = OrtRuntime::resolve_dylib_candidates(dylib_path);
        let mut handle = ptr::null_mut();
        for cand in &candidates {
            let h = unsafe { ort_dlopen(cand) };
            if !h.is_null() {
                handle = h;
                break;
            }
        }
        if handle.is_null() {
            return Err("could not load ONNX Runtime shared library; set ORT_DYLIB_PATH".into());
        }
        unsafe {
            let sym_name = CString::new("OrtGetApiBase").unwrap();
            let sym = ort_dlsym(handle, &sym_name);
            if sym.is_null() {
                ort_dlclose(handle);
                return Err("OrtGetApiBase symbol missing in ONNX Runtime".into());
            }
            let get_api_base: unsafe extern "C" fn() -> *const OrtApiBase =
                std::mem::transmute(sym);
            let base = get_api_base();
            if base.is_null() {
                ort_dlclose(handle);
                return Err("OrtGetApiBase returned null".into());
            }
            let mut api_table = ptr::null();
            for ver in (14..=20).rev() {
                let p = ((*base).get_api)(ver);
                if !p.is_null() {
                    api_table = p;
                    break;
                }
            }
            if api_table.is_null() {
                ort_dlclose(handle);
                return Err("OrtGetApiBase->GetApi returned null".into());
            }
            let mut rt = Self {
                _lib_handle: handle,
                api_table,
                env: ptr::null_mut(),
                memory_info: ptr::null_mut(),
            };
            let create_env: unsafe extern "C" fn(
                c_int,
                *const c_char,
                *mut OrtEnvPtr,
            ) -> OrtStatusPtr = std::mem::transmute(*api_table.add(IDX_CREATE_ENV));
            let log_id = CString::new("kaeru_onnx").unwrap();
            let st = create_env(ORT_LOGGING_LEVEL_WARNING, log_id.as_ptr(), &mut rt.env);
            rt.check_status(st)?;
            let disable_tel: unsafe extern "C" fn(OrtEnvPtr) -> OrtStatusPtr =
                std::mem::transmute(*api_table.add(IDX_DISABLE_TELEMETRY_EVENTS));
            let _ = rt.check_status(disable_tel(rt.env));

            let create_mem: unsafe extern "C" fn(
                c_int,
                c_int,
                *mut OrtMemoryInfoPtr,
            ) -> OrtStatusPtr = std::mem::transmute(*api_table.add(IDX_CREATE_CPU_MEMORY_INFO));
            let mem_st = create_mem(ORT_ARENA_ALLOCATOR, ORT_MEM_TYPE_DEFAULT, &mut rt.memory_info);
            rt.check_status(mem_st)?;
            Ok(rt)
        }
    }

    fn create_session(
        &self,
        model_path: &Path,
        intra_threads: i32,
        disable_arena: bool,
    ) -> Result<OrtSessionPtr, String> {
        if !model_path.is_file() {
            return Err(format!(
                "ONNX model file not found: {}",
                model_path.display()
            ));
        }
        let model_canon = model_path.canonicalize().map_err(|e| e.to_string())?;
        #[cfg(not(windows))]
        let model_cstr = CString::new(model_canon.to_string_lossy().as_bytes())
            .map_err(|_| "invalid model path")?;
        #[cfg(windows)]
        let model_wide: Vec<u16> = {
            use std::os::windows::ffi::OsStrExt;
            let raw = model_canon.to_string_lossy();
            let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
            std::ffi::OsStr::new(stripped)
                .encode_wide()
                .chain(Some(0))
                .collect()
        };

        unsafe {
            let create_opts: unsafe extern "C" fn(*mut OrtSessionOptionsPtr) -> OrtStatusPtr =
                std::mem::transmute(*self.api_table.add(IDX_CREATE_SESSION_OPTIONS));
            let disable_pattern: unsafe extern "C" fn(OrtSessionOptionsPtr) -> OrtStatusPtr =
                std::mem::transmute(*self.api_table.add(IDX_DISABLE_MEM_PATTERN));
            let disable_cpu_arena: unsafe extern "C" fn(OrtSessionOptionsPtr) -> OrtStatusPtr =
                std::mem::transmute(*self.api_table.add(IDX_DISABLE_CPU_MEM_ARENA));
            let set_opt_level: unsafe extern "C" fn(OrtSessionOptionsPtr, c_int) -> OrtStatusPtr =
                std::mem::transmute(*self.api_table.add(IDX_SET_SESSION_GRAPH_OPT_LEVEL));
            let set_intra: unsafe extern "C" fn(OrtSessionOptionsPtr, c_int) -> OrtStatusPtr =
                std::mem::transmute(*self.api_table.add(IDX_SET_INTRA_OP_NUM_THREADS));
            let set_inter: unsafe extern "C" fn(OrtSessionOptionsPtr, c_int) -> OrtStatusPtr =
                std::mem::transmute(*self.api_table.add(IDX_SET_INTER_OP_NUM_THREADS));
            let add_cfg: unsafe extern "C" fn(
                OrtSessionOptionsPtr,
                *const c_char,
                *const c_char,
            ) -> OrtStatusPtr =
                std::mem::transmute(*self.api_table.add(IDX_ADD_SESSION_CONFIG_ENTRY));
            #[cfg(not(windows))]
            let create_sess: unsafe extern "C" fn(
                OrtEnvPtr,
                *const c_char,
                OrtSessionOptionsPtr,
                *mut OrtSessionPtr,
            ) -> OrtStatusPtr = std::mem::transmute(*self.api_table.add(IDX_CREATE_SESSION));
            #[cfg(windows)]
            let create_sess: unsafe extern "C" fn(
                OrtEnvPtr,
                *const u16,
                OrtSessionOptionsPtr,
                *mut OrtSessionPtr,
            ) -> OrtStatusPtr = std::mem::transmute(*self.api_table.add(IDX_CREATE_SESSION));
            let release_opts: unsafe extern "C" fn(OrtSessionOptionsPtr) =
                std::mem::transmute(*self.api_table.add(IDX_RELEASE_SESSION_OPTIONS));

            let mut opts: OrtSessionOptionsPtr = ptr::null_mut();
            self.check_status(create_opts(&mut opts))?;
            let mut session: OrtSessionPtr = ptr::null_mut();
            let setup_res = (|| -> Result<(), String> {
                self.check_status(set_opt_level(opts, ORT_ENABLE_ALL))?;
                self.check_status(set_intra(opts, intra_threads.max(1)))?;
                self.check_status(set_inter(opts, 1))?;
                // Dynamic sequence lengths & candidate counts vary every keystroke; disabling
                // memory pattern + CPU arena prevents peak buffers from staying pinned in RSS.
                self.check_status(disable_pattern(opts))?;
                if disable_arena {
                    self.check_status(disable_cpu_arena(opts))?;
                }
                let k_denorm = CString::new("session.set_denormal_as_zero").unwrap();
                let v_one = CString::new("1").unwrap();
                let _ = self.check_status(add_cfg(opts, k_denorm.as_ptr(), v_one.as_ptr()));
                let k_spin = CString::new("session.intra_op.allow_spinning").unwrap();
                let v_zero = CString::new("0").unwrap();
                let _ = self.check_status(add_cfg(opts, k_spin.as_ptr(), v_zero.as_ptr()));
                #[cfg(not(windows))]
                let st = create_sess(self.env, model_cstr.as_ptr(), opts, &mut session);
                #[cfg(windows)]
                let st = create_sess(self.env, model_wide.as_ptr(), opts, &mut session);
                self.check_status(st)
            })();
            release_opts(opts);
            setup_res?;
            Ok(session)
        }
    }
}

impl Drop for SharedOrtEnv {
    fn drop(&mut self) {
        unsafe {
            if !self.api_table.is_null() {
                if !self.memory_info.is_null() {
                    let rel: unsafe extern "C" fn(OrtMemoryInfoPtr) =
                        std::mem::transmute(*self.api_table.add(IDX_RELEASE_MEMORY_INFO));
                    rel(self.memory_info);
                }
                if !self.env.is_null() {
                    let rel: unsafe extern "C" fn(OrtEnvPtr) =
                        std::mem::transmute(*self.api_table.add(IDX_RELEASE_ENV));
                    rel(self.env);
                }
            }
            if !self._lib_handle.is_null() {
                ort_dlclose(self._lib_handle);
            }
        }
    }
}

/// Unified single-backbone runtime with external mmap embeddings & shared Prefix KV cache.
/// Eliminates the 2x weight duplication of Split-ONNX and keeps the 102K vocab table out of heap RSS.
struct UnifiedSharedRuntime {
    env: SharedOrtEnv,
    backbone_session: OrtSessionPtr,
    head_session: OrtSessionPtr,
    embeddings: MmapEmbeddingTable,
    dims: PrefixKvDims,
    cache: Option<CachedPrefixKv>,
    emb_scratch: Vec<f32>,
    dummy_past_k: Vec<f32>,
    dummy_past_v: Vec<f32>,
}

unsafe impl Send for UnifiedSharedRuntime {}

impl UnifiedSharedRuntime {
    fn new(
        backbone_path: &Path,
        head_path: &Path,
        emb_path: &Path,
        dims: PrefixKvDims,
        dylib_path: Option<&Path>,
        intra_threads: i32,
    ) -> Result<Self, String> {
        let embeddings = MmapEmbeddingTable::open(emb_path)?;
        if embeddings.hidden_size != dims.hidden_size {
            return Err(format!(
                "embedding hidden_size ({}) != model config hidden_size ({})",
                embeddings.hidden_size, dims.hidden_size
            ));
        }
        let env = SharedOrtEnv::new(dylib_path)?;
        let backbone_session = env.create_session(backbone_path, intra_threads, true)?;
        let head_session = match env.create_session(head_path, intra_threads.min(2), true) {
            Ok(s) => s,
            Err(e) => {
                unsafe {
                    let rel: unsafe extern "C" fn(OrtSessionPtr) =
                        std::mem::transmute(*env.api_table.add(IDX_RELEASE_SESSION));
                    rel(backbone_session);
                }
                return Err(e);
            }
        };
        let dummy_kv_len = dims.num_layers * dims.num_heads * dims.head_dim;
        trim_process_heap();
        Ok(Self {
            env,
            backbone_session,
            head_session,
            embeddings,
            dims,
            cache: None,
            emb_scratch: Vec::new(),
            dummy_past_k: vec![0.0_f32; dummy_kv_len],
            dummy_past_v: vec![0.0_f32; dummy_kv_len],
        })
    }

    fn encode_prefix(
        &mut self,
        prefix_ids: &[i64],
        prefix_mask: &mut [i64],
    ) -> Result<CachedPrefixKv, String> {
        let prefix_len = prefix_ids.len();
        if prefix_len == 0 || prefix_mask.len() != prefix_len {
            return Err("invalid prefix input lengths".into());
        }
        self.embeddings.lookup_into(prefix_ids, &mut self.emb_scratch);
        let dims = self.dims;

        unsafe {
            let create_tensor: unsafe extern "C" fn(
                OrtMemoryInfoPtr,
                *mut c_void,
                usize,
                *const i64,
                usize,
                c_int,
                *mut OrtValuePtr,
            ) -> OrtStatusPtr =
                std::mem::transmute(*self.env.api_table.add(IDX_CREATE_TENSOR_WITH_DATA));
            let run_fn: unsafe extern "C" fn(
                OrtSessionPtr,
                OrtRunOptionsPtr,
                *const *const c_char,
                *const OrtValuePtr,
                usize,
                *const *const c_char,
                usize,
                *mut OrtValuePtr,
            ) -> OrtStatusPtr = std::mem::transmute(*self.env.api_table.add(IDX_RUN));
            let get_data: unsafe extern "C" fn(OrtValuePtr, *mut *mut c_void) -> OrtStatusPtr =
                std::mem::transmute(*self.env.api_table.add(IDX_GET_TENSOR_MUTABLE_DATA));
            let release_val: unsafe extern "C" fn(OrtValuePtr) =
                std::mem::transmute(*self.env.api_table.add(IDX_RELEASE_VALUE));

            let h_shape = [1_i64, prefix_len as i64, dims.hidden_size as i64];
            let m_shape = [1_i64, prefix_len as i64];
            let pm_shape = [1_i64, 1_i64];
            let pkv_shape = [
                dims.num_layers as i64,
                1_i64,
                dims.num_heads as i64,
                1_i64,
                dims.head_dim as i64,
            ];
            let mut dummy_pm = [0_i64];
            let mut pos_offset = 0_i64;

            let mut vals: [OrtValuePtr; 6] = [ptr::null_mut(); 6];
            let release_all = |vs: &[OrtValuePtr; 6]| {
                for &v in vs {
                    if !v.is_null() {
                        release_val(v);
                    }
                }
            };

            let build_res = (|| -> Result<(), String> {
                self.env.check_status(create_tensor(
                    self.env.memory_info,
                    self.emb_scratch.as_mut_ptr() as *mut c_void,
                    std::mem::size_of_val(self.emb_scratch.as_slice()),
                    h_shape.as_ptr(),
                    h_shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                    &mut vals[0],
                ))?;
                self.env.check_status(create_tensor(
                    self.env.memory_info,
                    prefix_mask.as_mut_ptr() as *mut c_void,
                    std::mem::size_of_val(prefix_mask),
                    m_shape.as_ptr(),
                    m_shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                    &mut vals[1],
                ))?;
                self.env.check_status(create_tensor(
                    self.env.memory_info,
                    dummy_pm.as_mut_ptr() as *mut c_void,
                    std::mem::size_of_val(&dummy_pm),
                    pm_shape.as_ptr(),
                    pm_shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                    &mut vals[2],
                ))?;
                self.env.check_status(create_tensor(
                    self.env.memory_info,
                    self.dummy_past_k.as_mut_ptr() as *mut c_void,
                    std::mem::size_of_val(self.dummy_past_k.as_slice()),
                    pkv_shape.as_ptr(),
                    pkv_shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                    &mut vals[3],
                ))?;
                self.env.check_status(create_tensor(
                    self.env.memory_info,
                    self.dummy_past_v.as_mut_ptr() as *mut c_void,
                    std::mem::size_of_val(self.dummy_past_v.as_slice()),
                    pkv_shape.as_ptr(),
                    pkv_shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                    &mut vals[4],
                ))?;
                self.env.check_status(create_tensor(
                    self.env.memory_info,
                    (&mut pos_offset as *mut i64) as *mut c_void,
                    std::mem::size_of::<i64>(),
                    ptr::null(),
                    0,
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                    &mut vals[5],
                ))?;
                Ok(())
            })();
            if let Err(e) = build_res {
                release_all(&vals);
                return Err(e);
            }

            let in_c = [
                CString::new("hidden_states").unwrap(),
                CString::new("attention_mask").unwrap(),
                CString::new("past_mask").unwrap(),
                CString::new("past_k").unwrap(),
                CString::new("past_v").unwrap(),
                CString::new("pos_offset").unwrap(),
            ];
            let in_names: [*const c_char; 6] = [
                in_c[0].as_ptr(),
                in_c[1].as_ptr(),
                in_c[2].as_ptr(),
                in_c[3].as_ptr(),
                in_c[4].as_ptr(),
                in_c[5].as_ptr(),
            ];
            let out_c = [
                CString::new("pooled_repr").unwrap(),
                CString::new("present_k").unwrap(),
                CString::new("present_v").unwrap(),
            ];
            let out_names = [out_c[0].as_ptr(), out_c[1].as_ptr(), out_c[2].as_ptr()];
            let mut outs: [OrtValuePtr; 3] = [ptr::null_mut(); 3];

            let status = run_fn(
                self.backbone_session,
                ptr::null(),
                in_names.as_ptr(),
                vals.as_ptr(),
                vals.len(),
                out_names.as_ptr(),
                out_names.len(),
                outs.as_mut_ptr(),
            );
            release_all(&vals);
            if let Err(e) = self.env.check_status(status) {
                for &o in &outs {
                    if !o.is_null() {
                        release_val(o);
                    }
                }
                return Err(e);
            }

            let repr_len = dims.hidden_size;
            let kv_len = dims.num_layers * dims.num_heads * prefix_len * dims.head_dim;
            let extract = |val: OrtValuePtr, len: usize| -> Result<Vec<f32>, String> {
                let mut raw_ptr: *mut c_void = ptr::null_mut();
                self.env.check_status(get_data(val, &mut raw_ptr))?;
                Ok(std::slice::from_raw_parts(raw_ptr as *const f32, len).to_vec())
            };
            let res = (|| -> Result<CachedPrefixKv, String> {
                let prefix_repr = extract(outs[0], repr_len)?;
                let prefix_k = extract(outs[1], kv_len)?;
                let prefix_v = extract(outs[2], kv_len)?;
                Ok(CachedPrefixKv {
                    prefix_ids: prefix_ids.to_vec(),
                    prefix_len,
                    prefix_repr,
                    prefix_k,
                    prefix_v,
                })
            })();
            for &o in &outs {
                if !o.is_null() {
                    release_val(o);
                }
            }
            res
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn score_candidates(
        &mut self,
        prefix_ids: &[i64],
        prefix_mask: &mut [i64],
        candidate_ids: &[i64],
        candidate_mask: &mut [i64],
        features: &mut [f32],
        num_candidates: usize,
        cand_seq_len: usize,
        feature_dim: usize,
        baseline_index: i64,
    ) -> Result<Vec<f32>, String> {
        let cache_hit = self
            .cache
            .as_ref()
            .is_some_and(|c| c.prefix_ids == prefix_ids);
        if !cache_hit {
            let encoded = self.encode_prefix(prefix_ids, prefix_mask)?;
            self.cache = Some(encoded);
        }

        self.embeddings.lookup_into(candidate_ids, &mut self.emb_scratch);
        let dims = self.dims;
        let cached = self.cache.as_mut().unwrap();
        let prefix_len = cached.prefix_len;

        unsafe {
            let create_tensor: unsafe extern "C" fn(
                OrtMemoryInfoPtr,
                *mut c_void,
                usize,
                *const i64,
                usize,
                c_int,
                *mut OrtValuePtr,
            ) -> OrtStatusPtr =
                std::mem::transmute(*self.env.api_table.add(IDX_CREATE_TENSOR_WITH_DATA));
            let run_fn: unsafe extern "C" fn(
                OrtSessionPtr,
                OrtRunOptionsPtr,
                *const *const c_char,
                *const OrtValuePtr,
                usize,
                *const *const c_char,
                usize,
                *mut OrtValuePtr,
            ) -> OrtStatusPtr = std::mem::transmute(*self.env.api_table.add(IDX_RUN));
            let get_data: unsafe extern "C" fn(OrtValuePtr, *mut *mut c_void) -> OrtStatusPtr =
                std::mem::transmute(*self.env.api_table.add(IDX_GET_TENSOR_MUTABLE_DATA));
            let release_val: unsafe extern "C" fn(OrtValuePtr) =
                std::mem::transmute(*self.env.api_table.add(IDX_RELEASE_VALUE));

            // Step 1: Run unified backbone on candidates attending to cached prefix K/V.
            let h_shape = [
                num_candidates as i64,
                cand_seq_len as i64,
                dims.hidden_size as i64,
            ];
            let m_shape = [num_candidates as i64, cand_seq_len as i64];
            let pm_shape = [1_i64, prefix_len as i64];
            let kv_shape = [
                dims.num_layers as i64,
                1_i64,
                dims.num_heads as i64,
                prefix_len as i64,
                dims.head_dim as i64,
            ];
            let mut pos_offset = prefix_len as i64;

            let mut bb_vals: [OrtValuePtr; 6] = [ptr::null_mut(); 6];
            let release_bb = |vs: &[OrtValuePtr; 6]| {
                for &v in vs {
                    if !v.is_null() {
                        release_val(v);
                    }
                }
            };
            let bb_build = (|| -> Result<(), String> {
                self.env.check_status(create_tensor(
                    self.env.memory_info,
                    self.emb_scratch.as_mut_ptr() as *mut c_void,
                    std::mem::size_of_val(self.emb_scratch.as_slice()),
                    h_shape.as_ptr(),
                    h_shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                    &mut bb_vals[0],
                ))?;
                self.env.check_status(create_tensor(
                    self.env.memory_info,
                    candidate_mask.as_mut_ptr() as *mut c_void,
                    std::mem::size_of_val(candidate_mask),
                    m_shape.as_ptr(),
                    m_shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                    &mut bb_vals[1],
                ))?;
                self.env.check_status(create_tensor(
                    self.env.memory_info,
                    prefix_mask.as_mut_ptr() as *mut c_void,
                    std::mem::size_of_val(prefix_mask),
                    pm_shape.as_ptr(),
                    pm_shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                    &mut bb_vals[2],
                ))?;
                self.env.check_status(create_tensor(
                    self.env.memory_info,
                    cached.prefix_k.as_mut_ptr() as *mut c_void,
                    std::mem::size_of_val(cached.prefix_k.as_slice()),
                    kv_shape.as_ptr(),
                    kv_shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                    &mut bb_vals[3],
                ))?;
                self.env.check_status(create_tensor(
                    self.env.memory_info,
                    cached.prefix_v.as_mut_ptr() as *mut c_void,
                    std::mem::size_of_val(cached.prefix_v.as_slice()),
                    kv_shape.as_ptr(),
                    kv_shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                    &mut bb_vals[4],
                ))?;
                self.env.check_status(create_tensor(
                    self.env.memory_info,
                    (&mut pos_offset as *mut i64) as *mut c_void,
                    std::mem::size_of::<i64>(),
                    ptr::null(),
                    0,
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                    &mut bb_vals[5],
                ))?;
                Ok(())
            })();
            if let Err(e) = bb_build {
                release_bb(&bb_vals);
                return Err(e);
            }

            let bb_in_c = [
                CString::new("hidden_states").unwrap(),
                CString::new("attention_mask").unwrap(),
                CString::new("past_mask").unwrap(),
                CString::new("past_k").unwrap(),
                CString::new("past_v").unwrap(),
                CString::new("pos_offset").unwrap(),
            ];
            let bb_in_names: [*const c_char; 6] = [
                bb_in_c[0].as_ptr(),
                bb_in_c[1].as_ptr(),
                bb_in_c[2].as_ptr(),
                bb_in_c[3].as_ptr(),
                bb_in_c[4].as_ptr(),
                bb_in_c[5].as_ptr(),
            ];
            let bb_out_c = CString::new("pooled_repr").unwrap();
            let bb_out_names = [bb_out_c.as_ptr()];
            let mut cand_repr_val: OrtValuePtr = ptr::null_mut();

            let bb_st = run_fn(
                self.backbone_session,
                ptr::null(),
                bb_in_names.as_ptr(),
                bb_vals.as_ptr(),
                bb_vals.len(),
                bb_out_names.as_ptr(),
                bb_out_names.len(),
                &mut cand_repr_val,
            );
            release_bb(&bb_vals);
            if let Err(e) = self.env.check_status(bb_st) {
                if !cand_repr_val.is_null() {
                    release_val(cand_repr_val);
                }
                return Err(e);
            }

            // Step 2: Run tiny scoring head directly on OrtValue `cand_repr_val` (zero copy!).
            let repr_shape = [1_i64, dims.hidden_size as i64];
            let feat_shape = [num_candidates as i64, feature_dim as i64];
            let mut base_scalar = baseline_index;

            let mut hd_vals: [OrtValuePtr; 4] = [ptr::null_mut(); 4];
            hd_vals[1] = cand_repr_val;
            let release_hd = |vs: &[OrtValuePtr; 4]| {
                for &v in vs {
                    if !v.is_null() {
                        release_val(v);
                    }
                }
            };
            let hd_build = (|| -> Result<(), String> {
                self.env.check_status(create_tensor(
                    self.env.memory_info,
                    cached.prefix_repr.as_mut_ptr() as *mut c_void,
                    std::mem::size_of_val(cached.prefix_repr.as_slice()),
                    repr_shape.as_ptr(),
                    repr_shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                    &mut hd_vals[0],
                ))?;
                self.env.check_status(create_tensor(
                    self.env.memory_info,
                    features.as_mut_ptr() as *mut c_void,
                    std::mem::size_of_val(features),
                    feat_shape.as_ptr(),
                    feat_shape.len(),
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_FLOAT,
                    &mut hd_vals[2],
                ))?;
                self.env.check_status(create_tensor(
                    self.env.memory_info,
                    (&mut base_scalar as *mut i64) as *mut c_void,
                    std::mem::size_of::<i64>(),
                    ptr::null(),
                    0,
                    ONNX_TENSOR_ELEMENT_DATA_TYPE_INT64,
                    &mut hd_vals[3],
                ))?;
                Ok(())
            })();
            if let Err(e) = hd_build {
                release_hd(&hd_vals);
                return Err(e);
            }

            let hd_in_c = [
                CString::new("prefix_repr").unwrap(),
                CString::new("candidate_repr").unwrap(),
                CString::new("features").unwrap(),
                CString::new("baseline_index").unwrap(),
            ];
            let hd_in_names: [*const c_char; 4] = [
                hd_in_c[0].as_ptr(),
                hd_in_c[1].as_ptr(),
                hd_in_c[2].as_ptr(),
                hd_in_c[3].as_ptr(),
            ];
            let hd_out_c = CString::new("logits").unwrap();
            let hd_out_names = [hd_out_c.as_ptr()];
            let mut logits_val: OrtValuePtr = ptr::null_mut();

            let hd_st = run_fn(
                self.head_session,
                ptr::null(),
                hd_in_names.as_ptr(),
                hd_vals.as_ptr(),
                hd_vals.len(),
                hd_out_names.as_ptr(),
                hd_out_names.len(),
                &mut logits_val,
            );
            release_hd(&hd_vals);
            self.env.check_status(hd_st)?;

            let mut raw_ptr: *mut c_void = ptr::null_mut();
            if let Err(e) = self.env.check_status(get_data(logits_val, &mut raw_ptr)) {
                release_val(logits_val);
                return Err(e);
            }
            let logits =
                std::slice::from_raw_parts(raw_ptr as *const f32, num_candidates + 1).to_vec();
            release_val(logits_val);
            // Return transient activation buffers allocated during multi-candidate ORT Run to OS.
            trim_process_heap();
            Ok(logits)
        }
    }
}

impl Drop for UnifiedSharedRuntime {
    fn drop(&mut self) {
        unsafe {
            if !self.env.api_table.is_null() {
                let rel: unsafe extern "C" fn(OrtSessionPtr) =
                    std::mem::transmute(*self.env.api_table.add(IDX_RELEASE_SESSION));
                if !self.head_session.is_null() {
                    rel(self.head_session);
                }
                if !self.backbone_session.is_null() {
                    rel(self.backbone_session);
                }
            }
        }
    }
}

struct SplitSharedRuntime {
    prefix_rt: OrtRuntime,
    cand_rt: OrtRuntime,
    dims: PrefixKvDims,
    cache: Option<CachedPrefixKv>,
}

impl Drop for OrtRuntime {
    fn drop(&mut self) {
        unsafe {
            if !self.api_table.is_null() {
                if !self.memory_info.is_null() {
                    let rel: unsafe extern "C" fn(OrtMemoryInfoPtr) =
                        std::mem::transmute(*self.api_table.add(IDX_RELEASE_MEMORY_INFO));
                    rel(self.memory_info);
                }
                if !self.session.is_null() {
                    let rel: unsafe extern "C" fn(OrtSessionPtr) =
                        std::mem::transmute(*self.api_table.add(IDX_RELEASE_SESSION));
                    rel(self.session);
                }
                if !self.env.is_null() {
                    let rel: unsafe extern "C" fn(OrtEnvPtr) =
                        std::mem::transmute(*self.api_table.add(IDX_RELEASE_ENV));
                    rel(self.env);
                }
            }
            if !self._lib_handle.is_null() {
                ort_dlclose(self._lib_handle);
            }
        }
    }
}

pub struct OnnxCrossEncoderReranker {
    tokenizer: UnigramTokenizer,
    runtime: OrtRuntime,
    pub max_tokens: usize,
    pub max_candidates: usize,
    pub decision_config: DecisionConfig,
    input_format: String,
    model_label: &'static str,
}

impl OnnxCrossEncoderReranker {
    pub fn new(
        model_path: &Path,
        tokenizer_path: &Path,
        dylib_path: Option<&Path>,
    ) -> Result<Self, String> {
        let tokenizer = UnigramTokenizer::from_file(tokenizer_path)?;
        let runtime = OrtRuntime::new(model_path, dylib_path, 2)?;
        let is_int8 = model_path
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.contains("int8") || s.contains("qint8"));
        let config_path = model_path.with_extension("config.json");
        let config: Value = if config_path.exists() {
            serde_json::from_slice(&std::fs::read(&config_path).map_err(|e| e.to_string())?)
                .map_err(|_| "invalid reranker model config")?
        } else {
            Value::Null
        };
        let input_format = config["input_format"]
            .as_str()
            .unwrap_or("legacy")
            .to_owned();
        let diff_input = input_format != "legacy";
        if !matches!(input_format.as_str(), "legacy" | "diff_v1" | "plan_v2") {
            return Err("unsupported reranker input format".into());
        }
        let decision_config = config
            .get("decision_config")
            .map(|c| serde_json::from_value(c.clone()))
            .transpose()
            .map_err(|_| "invalid reranker decision config")?
            .unwrap_or_else(|| {
                let mut cfg = DecisionConfig::default();
                if input_format == "plan_v2" {
                    cfg.mozc_rank_weight = 0.2;
                }
                cfg
            });
        Ok(Self {
            tokenizer,
            runtime,
            max_tokens: 192,
            max_candidates: if diff_input { 12 } else { 8 },
            decision_config,
            input_format: input_format.clone(),
            model_label: if input_format == "plan_v2" && is_int8 {
                "onnx_cross_encoder_plan_v2_int8"
            } else if input_format == "plan_v2" {
                "onnx_cross_encoder_plan_v2_fp32"
            } else if diff_input && is_int8 {
                "onnx_cross_encoder_diff_v1_int8"
            } else if diff_input {
                "onnx_cross_encoder_diff_v1_fp32"
            } else if is_int8 {
                "onnx_cross_encoder_tiny_v2_int8"
            } else {
                "onnx_cross_encoder_tiny_v2_fp32"
            },
        })
    }

    pub fn tokenizer(&self) -> &UnigramTokenizer {
        &self.tokenizer
    }

    pub fn score_pairs(&mut self, pairs: &[(String, String)]) -> Result<Vec<f32>, String> {
        if pairs.is_empty() {
            return Ok(Vec::new());
        }
        let encoded: Vec<Vec<i64>> = pairs
            .iter()
            .map(|(q, p)| self.tokenizer.encode_pair(q, p, self.max_tokens))
            .collect();
        let batch_size = encoded.len();
        let max_len = encoded.iter().map(Vec::len).max().unwrap_or(1);

        let mut input_ids = vec![PAD_TOKEN_ID; batch_size * max_len];
        let mut attention_mask = vec![0i64; batch_size * max_len];
        for (row, seq) in encoded.iter().enumerate() {
            let offset = row * max_len;
            for (col, &tok) in seq.iter().enumerate() {
                input_ids[offset + col] = tok;
                attention_mask[offset + col] = 1;
            }
        }
        self.runtime
            .run_batch(&mut input_ids, &mut attention_mask, batch_size, max_len)
    }

    pub fn score_request_candidates(
        &mut self,
        request: &Request,
        candidates: &[Candidate],
        metadata: &[CandidateMetadata],
    ) -> Result<Vec<f32>, String> {
        validate_model_scope(request)?;
        let k = candidates.len().min(self.max_candidates);
        if k == 0 {
            return Ok(Vec::new());
        }
        let pairs: Vec<(String, String)> = (0..k)
            .map(|i| {
                if self.input_format != "legacy" {
                    let base = (0..k)
                        .find(|&j| {
                            metadata
                                .get(j)
                                .is_none_or(|m| m.edit_kind == EditKind::Exact)
                        })
                        .unwrap_or(0);
                    let formatter = if self.input_format == "plan_v2" {
                        format_plan_reranker_pair
                    } else {
                        format_diff_reranker_pair
                    };
                    formatter(
                        request,
                        &candidates[i],
                        metadata.get(i),
                        &candidates[base].text,
                    )
                } else {
                    format_reranker_pair(request, &candidates[i], metadata.get(i))
                }
            })
            .collect();
        self.score_pairs(&pairs)
    }

    pub fn evaluate_decision(
        &mut self,
        request: &Request,
        candidates: &[Candidate],
        metadata: &[CandidateMetadata],
    ) -> Result<(Vec<usize>, DecisionTier), String> {
        let raw_scores = self.score_request_candidates(request, candidates, metadata)?;
        let (order, tier, _) = apply_decision_policy(
            request,
            candidates,
            metadata,
            &raw_scores,
            &self.decision_config,
        );
        Ok((order, tier))
    }
}

impl Reranker for OnnxCrossEncoderReranker {
    fn name(&self) -> &'static str {
        self.model_label
    }

    fn rank(
        &mut self,
        request: &Request,
        candidates: &[Candidate],
        _budget: Duration,
    ) -> Result<Vec<usize>, String> {
        let (order, _) = self.evaluate_decision(request, candidates, &[])?;
        Ok(order)
    }

    fn rank_with_metadata(
        &mut self,
        request: &Request,
        candidates: &[Candidate],
        metadata: &[CandidateMetadata],
        _budget: Duration,
        cancellation: &CancellationToken,
    ) -> Result<Vec<usize>, String> {
        if cancellation.is_cancelled() {
            return Err("superseded request".into());
        }
        let (order, _) = self.evaluate_decision(request, candidates, metadata)?;
        if cancellation.is_cancelled() {
            return Err("superseded request".into());
        }
        Ok(order)
    }
}

/// A generated draft is independently reading-verified before ONNX sees it.
pub struct HybridReranker {
    pub draft: crate::resident::ResidentZenz,
    pub verifier: crate::resident::MozcWorker,
    pub judge: OnnxCrossEncoderReranker,
}
impl Reranker for HybridReranker {
    fn name(&self) -> &'static str {
        "resident_zenz_onnx_hybrid"
    }
    fn rank(
        &mut self,
        request: &Request,
        candidates: &[Candidate],
        budget: Duration,
    ) -> Result<Vec<usize>, String> {
        self.rank_with_metadata(
            request,
            candidates,
            &[],
            budget,
            &CancellationToken::never(),
        )
    }
    fn rank_with_metadata(
        &mut self,
        request: &Request,
        candidates: &[Candidate],
        metadata: &[CandidateMetadata],
        budget: Duration,
        cancellation: &CancellationToken,
    ) -> Result<Vec<usize>, String> {
        let result =
            self.rerank_with_metadata(request, candidates, metadata, budget, cancellation)?;
        result
            .iter()
            .map(|c| {
                candidates
                    .iter()
                    .position(|old| old.text == c.text)
                    .ok_or_else(|| "generated drafts require the surface-result API".into())
            })
            .collect()
    }
    fn rerank_with_metadata(
        &mut self,
        request: &Request,
        candidates: &[Candidate],
        metadata: &[CandidateMetadata],
        budget: Duration,
        cancellation: &CancellationToken,
    ) -> Result<Vec<Candidate>, String> {
        validate_model_scope(request)?;
        if cancellation.is_cancelled() {
            return Err("superseded request".into());
        }
        let started = std::time::Instant::now();
        let draft = self.draft.generate(request, budget / 2, cancellation).ok();
        let draft = if let Some(text) = draft {
            if crate::resident::verify_zenz_draft(
                &mut self.verifier,
                request,
                &text,
                candidates,
                metadata,
                budget.saturating_sub(started.elapsed()) / 2,
                cancellation,
            )
            .unwrap_or(false)
            {
                Some(text)
            } else {
                None
            }
        } else {
            None
        };
        if cancellation.is_cancelled() || started.elapsed() >= budget {
            return Err("hybrid request cancelled or expired".into());
        }
        let base = metadata
            .iter()
            .position(|m| m.edit_kind == EditKind::Exact)
            .unwrap_or(0);
        let novel = draft
            .as_ref()
            .filter(|t| !candidates.iter().any(|c| &c.text == *t));
        let mut indices: Vec<usize> = (0..candidates
            .len()
            .min(self.judge.max_candidates - usize::from(novel.is_some())))
            .collect();
        if base < candidates.len() && !indices.contains(&base) {
            if let Some(last) = indices.last_mut() {
                *last = base;
            }
        }
        let mut pool: Vec<Candidate> = indices.iter().map(|&i| candidates[i].clone()).collect();
        let mut pool_meta: Vec<CandidateMetadata> = indices
            .iter()
            .map(|&i| {
                metadata
                    .get(i)
                    .cloned()
                    .unwrap_or_else(|| CandidateMetadata {
                        original_reading: request.reading.clone(),
                        candidate_reading: request.reading.clone(),
                        ..Default::default()
                    })
            })
            .collect();
        if let Some(text) = novel {
            pool.push(Candidate {
                text: text.clone(),
                source: "zenz_verified_draft".into(),
            });
            pool_meta.push(CandidateMetadata {
                candidate_id: candidates.len() as u32,
                original_reading: request.reading.clone(),
                candidate_reading: request.reading.clone(),
                ..Default::default()
            });
        } else if let Some(index) = draft
            .and_then(|t| candidates.iter().position(|c| c.text == t))
            .filter(|i| !indices.contains(i))
        {
            if let Some(slot) = indices.iter().rposition(|&i| i != base) {
                pool[slot] = candidates[index].clone();
                pool_meta[slot] =
                    metadata
                        .get(index)
                        .cloned()
                        .unwrap_or_else(|| CandidateMetadata {
                            original_reading: request.reading.clone(),
                            candidate_reading: request.reading.clone(),
                            ..Default::default()
                        });
            }
        }
        let order = self.judge.rank_with_metadata(
            request,
            &pool,
            &pool_meta,
            budget.saturating_sub(started.elapsed()),
            cancellation,
        )?;
        let mut result: Vec<Candidate> = order.into_iter().map(|i| pool[i].clone()).collect();
        for c in candidates {
            if !result.iter().any(|r| r.text == c.text) {
                result.push(c.clone());
            }
        }
        result.truncate(64);
        Ok(result)
    }
}

#[derive(Clone, Debug)]
pub struct SharedDecisionFeatureStats {
    pub input_schema: String,
    pub cost_mean: f64,
    pub cost_std: f64,
}

impl SharedDecisionFeatureStats {
    pub fn from_file(path: &Path) -> Result<Self, String> {
        let raw = std::fs::read_to_string(path)
            .map_err(|e| format!("failed to read feature_stats.json: {e}"))?;
        let val: Value =
            serde_json::from_str(&raw).map_err(|e| format!("invalid feature_stats.json: {e}"))?;
        let schema = val
            .get("input_schema")
            .and_then(Value::as_str)
            .unwrap_or("context_v1")
            .to_string();
        if schema != "context_v1" {
            return Err(format!(
                "SharedDecisionOnnxReranker requires input_schema=context_v1, got {schema}"
            ));
        }
        let cost_mean = val
            .get("cost_mean")
            .and_then(Value::as_f64)
            .ok_or("feature_stats.json missing cost_mean")?;
        let cost_std = val
            .get("cost_std")
            .and_then(Value::as_f64)
            .ok_or("feature_stats.json missing cost_std")?;
        if !cost_mean.is_finite() || !cost_std.is_finite() || cost_std <= 0.0 {
            return Err("invalid cost_mean/cost_std in feature_stats.json".into());
        }
        Ok(Self {
            input_schema: schema,
            cost_mean,
            cost_std,
        })
    }
}

#[derive(Clone, Debug)]
pub struct SharedDecisionGateConfig {
    pub max_candidates: usize,
    pub temperature: f32,
    pub min_margin: f32,
    pub min_prob: f32,
    pub intra_threads: i32,
    pub refine_segments: usize,
    pub refine_top_m: usize,
}

impl Default for SharedDecisionGateConfig {
    fn default() -> Self {
        Self {
            max_candidates: 16,
            temperature: 0.95,
            min_margin: 0.75,
            min_prob: 0.0,
            intra_threads: 4,
            refine_segments: 0,
            refine_top_m: 6,
        }
    }
}

fn tail_chars(s: &str, max_chars: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars {
        s.to_string()
    } else {
        chars[chars.len() - max_chars..].iter().collect()
    }
}

pub fn encode_shared_context_prefix(
    tokenizer: &UnigramTokenizer,
    reading: &str,
    preedit: &str,
    before: &str,
    history: &[String],
) -> Result<Vec<i64>, String> {
    let core = tokenizer.encode_single(&format!("読み: {reading}"));
    if core.len() > 240 {
        return Err("reading exceeds model token budget".into());
    }
    let section = |label: &str, text: &str| -> (Vec<i64>, Vec<i64>) {
        (
            tokenizer.encode_single(label),
            tokenizer.encode_single(text),
        )
    };
    let size = |part: &(Vec<i64>, Vec<i64>)| -> usize {
        if part.1.is_empty() {
            0
        } else {
            part.0.len() + part.1.len()
        }
    };
    let take = |part: &(Vec<i64>, Vec<i64>), budget: usize| -> Vec<i64> {
        if part.1.is_empty() || budget <= part.0.len() {
            return Vec::new();
        }
        let body_budget = budget - part.0.len();
        let start = part.1.len().saturating_sub(body_budget);
        let mut out = Vec::with_capacity(part.0.len() + (part.1.len() - start));
        out.extend_from_slice(&part.0);
        out.extend_from_slice(&part.1[start..]);
        out
    };

    let preedit_sec = section("入力中: ", preedit);
    let left_tail = tail_chars(before, 256);
    let left_sec = section("直前: ", &left_tail);
    let hist_joined: String = history
        .iter()
        .rev()
        .take(8)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .map(|s| s.as_str())
        .collect();
    let hist_tail = tail_chars(&hist_joined, 512);
    let hist_sec = section("履歴: ", &hist_tail);

    let mut budget = 254usize.saturating_sub(core.len());
    let preedit_ids = take(&preedit_sec, size(&preedit_sec).min(48).min(budget / 3));
    budget = budget.saturating_sub(preedit_ids.len());
    let history_budget = size(&hist_sec).min(if size(&left_sec) > 0 {
        budget / 2
    } else {
        budget
    });
    let left_ids = take(
        &left_sec,
        size(&left_sec).min(budget.saturating_sub(history_budget)),
    );
    let hist_ids = take(&hist_sec, budget.saturating_sub(left_ids.len()));

    let mut out =
        Vec::with_capacity(2 + hist_ids.len() + left_ids.len() + preedit_ids.len() + core.len());
    out.push(BOS_TOKEN_ID);
    out.extend_from_slice(&hist_ids);
    out.extend_from_slice(&left_ids);
    out.extend_from_slice(&preedit_ids);
    out.extend_from_slice(&core);
    out.push(EOS_TOKEN_ID);
    Ok(out)
}

pub fn prune_shared_candidates(candidates: &[Candidate], max_candidates: usize) -> Vec<usize> {
    if max_candidates == 0 || candidates.len() <= max_candidates {
        return (0..candidates.len()).collect();
    }
    let mut selected = Vec::with_capacity(max_candidates);
    let mut seen = vec![false; candidates.len()];
    let mut add = |idx: usize| {
        if idx < candidates.len() && !seen[idx] && selected.len() < max_candidates {
            seen[idx] = true;
            selected.push(idx);
        }
    };
    // 1. Always preserve Mozc baseline (index 0)
    add(0);
    // 2. Always preserve user dictionary entries and segment-refined candidates
    for (idx, c) in candidates.iter().enumerate() {
        if c.source == "user_dictionary" || c.source == "mozc_segment_refined" {
            add(idx);
        }
    }
    // 3. Fill remaining slots in native order
    for idx in 0..candidates.len() {
        add(idx);
    }
    selected.sort_unstable();
    selected
}

fn split_context_into_history_and_before(left: &str) -> (Vec<String>, String) {
    let trimmed = left.trim();
    if trimmed.is_empty() {
        return (Vec::new(), String::new());
    }
    let mut sentences = Vec::new();
    let mut current = String::new();
    for ch in trimmed.chars() {
        current.push(ch);
        if matches!(ch, '。' | '！' | '？' | '\n') {
            let s = current.trim().to_string();
            if !s.is_empty() {
                sentences.push(s);
            }
            current.clear();
        }
    }
    let rem = current.trim().to_string();
    if !rem.is_empty() {
        sentences.push(rem);
    }
    if sentences.len() <= 1 {
        return (Vec::new(), trimmed.to_string());
    }
    let before = sentences.pop().unwrap_or_default();
    (sentences, before)
}

pub struct SharedDecisionOnnxReranker {
    tokenizer: UnigramTokenizer,
    runtime: Option<OrtRuntime>,
    split_runtime: Option<SplitSharedRuntime>,
    unified_runtime: Option<UnifiedSharedRuntime>,
    stats: SharedDecisionFeatureStats,
    pub gate: SharedDecisionGateConfig,
    model_label: &'static str,
}

impl SharedDecisionOnnxReranker {
    pub fn new(
        model_path: &Path,
        tokenizer_path: &Path,
        feature_stats_path: &Path,
        dylib_path: Option<&Path>,
        gate: SharedDecisionGateConfig,
    ) -> Result<Self, String> {
        let tokenizer = UnigramTokenizer::from_file(tokenizer_path)?;
        let stats = SharedDecisionFeatureStats::from_file(feature_stats_path)?;
        let threads = gate.intra_threads.max(1);

        let file_name = model_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        let is_int8 = file_name.contains("int8") || file_name.contains("qint8");
        let is_explicit_unified = file_name.starts_with("unified_backbone");

        let config_path = feature_stats_path.with_file_name("config.json");
        let emb_path = model_path.with_file_name("embeddings.kaeru_emb");
        let unified_bb_path = if is_explicit_unified {
            model_path.to_path_buf()
        } else if is_int8 {
            model_path.with_file_name("unified_backbone.int8.onnx")
        } else {
            let int8_bb = model_path.with_file_name("unified_backbone.int8.onnx");
            let fp32_bb = model_path.with_file_name("unified_backbone.onnx");
            if fp32_bb.is_file() {
                fp32_bb
            } else {
                int8_bb
            }
        };
        let unified_hd_path = {
            let int8_hd = model_path.with_file_name("scoring_head.int8.onnx");
            let fp32_hd = model_path.with_file_name("scoring_head.onnx");
            if is_int8 && int8_hd.is_file() {
                int8_hd
            } else if fp32_hd.is_file() {
                fp32_hd
            } else {
                int8_hd
            }
        };
        let unified_is_int8 = unified_bb_path
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.contains("int8") || s.contains("qint8"));

        let prefix_path = model_path.with_file_name(if is_int8 {
            "prefix_encoder.int8.onnx"
        } else {
            "prefix_encoder.onnx"
        });
        let cand_path = model_path.with_file_name(if is_int8 {
            "candidate_scorer.int8.onnx"
        } else {
            "candidate_scorer.onnx"
        });

        let (runtime, split_runtime, unified_runtime, actual_int8) = if emb_path.is_file()
            && unified_bb_path.is_file()
            && unified_hd_path.is_file()
        {
            if let Some(dims) = PrefixKvDims::from_config_file(&config_path) {
                let u_rt = UnifiedSharedRuntime::new(
                    &unified_bb_path,
                    &unified_hd_path,
                    &emb_path,
                    dims,
                    dylib_path,
                    threads,
                )?;
                (None, None, Some(u_rt), unified_is_int8)
            } else {
                (
                    Some(OrtRuntime::new(model_path, dylib_path, threads)?),
                    None,
                    None,
                    is_int8,
                )
            }
        } else if prefix_path.is_file() && cand_path.is_file() {
            if let Some(dims) = PrefixKvDims::from_config_file(&config_path) {
                let prefix_rt = OrtRuntime::new(&prefix_path, dylib_path, threads)?;
                let cand_rt = OrtRuntime::new(&cand_path, dylib_path, threads)?;
                (
                    None,
                    Some(SplitSharedRuntime {
                        prefix_rt,
                        cand_rt,
                        dims,
                        cache: None,
                    }),
                    None,
                    is_int8,
                )
            } else {
                (
                    Some(OrtRuntime::new(model_path, dylib_path, threads)?),
                    None,
                    None,
                    is_int8,
                )
            }
        } else {
            (
                Some(OrtRuntime::new(model_path, dylib_path, threads)?),
                None,
                None,
                is_int8,
            )
        };

        Ok(Self {
            tokenizer,
            runtime,
            split_runtime,
            unified_runtime,
            stats,
            gate,
            model_label: if actual_int8 {
                "onnx_shared_decision_context_v1_int8"
            } else {
                "onnx_shared_decision_context_v1_fp32"
            },
        })
    }

    pub fn score_selected_candidates(
        &mut self,
        request: &Request,
        candidates: &[Candidate],
        metadata: &[CandidateMetadata],
        selected_indices: &[usize],
    ) -> Result<Vec<f32>, String> {
        if selected_indices.is_empty() {
            return Ok(Vec::new());
        }
        let baseline_text = candidates
            .first()
            .map(|c| c.text.as_str())
            .unwrap_or(request.reading.as_str());
        let left_only = request
            .context
            .split_once(" ||| ")
            .map(|(l, _)| l)
            .unwrap_or(request.context.as_str());

        let (history_sents, before_sent) = split_context_into_history_and_before(left_only);
        let mut prefix_ids = encode_shared_context_prefix(
            &self.tokenizer,
            &request.reading,
            baseline_text,
            &before_sent,
            &history_sents,
        )?;
        let mut prefix_mask = vec![1_i64; prefix_ids.len()];

        let reading_chars = request.reading.chars().count() as f32;
        let has_user_dict = selected_indices
            .iter()
            .any(|&idx| candidates[idx].source == "user_dictionary");

        let mut cand_seqs: Vec<Vec<i64>> = Vec::with_capacity(selected_indices.len());
        let mut features: Vec<f32> = Vec::with_capacity(selected_indices.len() * 18);

        for &orig_idx in selected_indices {
            let cand = &candidates[orig_idx];
            let meta = metadata.get(orig_idx);
            let cand_reading = meta
                .map(|m| m.candidate_reading.as_str())
                .unwrap_or(request.reading.as_str());
            let is_user_dict = cand.source == "user_dictionary";

            let body = if is_user_dict {
                format!(
                    "候補: {} 読み: {} ユーザー辞書: {}→{}",
                    cand.text, cand_reading, request.reading, cand.text
                )
            } else {
                format!("候補: {} 読み: {}", cand.text, cand_reading)
            };
            let mut body_ids = self.tokenizer.encode_single(&body);
            if body_ids.len() > 190 {
                body_ids.truncate(190);
            }
            let mut seq = Vec::with_capacity(body_ids.len() + 2);
            seq.push(BOS_TOKEN_ID);
            seq.extend_from_slice(&body_ids);
            seq.push(EOS_TOKEN_ID);
            cand_seqs.push(seq);

            let rank = meta.and_then(|m| m.mozc_rank);
            let cost = meta.and_then(|m| m.mozc_cost);
            let edit_nonzero = meta.is_some_and(|m| m.edit_kind != EditKind::Exact);
            let reading_changed = cand_reading != request.reading;
            let is_lattice = cand.source == "mozc_lattice";

            let f0 = rank.map(|r| ((r as f64) + 1.0).ln() as f32).unwrap_or(0.0);
            let f1 = if rank.is_none() { 1.0 } else { 0.0 };
            let f2 = cost
                .map(|c| (((c as f64) - self.stats.cost_mean) / self.stats.cost_std) as f32)
                .unwrap_or(0.0);
            let f3 = if cost.is_none() { 1.0 } else { 0.0 };
            let f4 = reading_chars / 128.0;
            let f5 = 1.0 / 32.0; // default single-path edge count when segment breakdown is absent
            let f6 = if edit_nonzero { 1.0 } else { 0.0 };
            let f7 = if reading_changed { 1.0 } else { 0.0 };
            let f8 = if is_user_dict { 1.0 } else { 0.0 };
            let f9 = if is_lattice { 1.0 } else { 0.0 };
            let f10 = 0.0_f32; // user frequency count (unknown)
            let f11 = if !edit_nonzero && !reading_changed {
                1.0
            } else {
                0.0
            };
            let f12 = if has_user_dict { 1.0 } else { 0.0 };
            let f13 = 0.0_f32; // user_frequency_known
            let f14 = 0.0_f32; // recency
            let f15 = 0.0_f32; // recency_known
            let f16 = 0.0_f32; // corpus_freq
            let f17 = 0.0_f32; // corpus_freq_known

            features.extend_from_slice(&[
                f0, f1, f2, f3, f4, f5, f6, f7, f8, f9, f10, f11, f12, f13, f14, f15, f16, f17,
            ]);
        }

        let max_len = cand_seqs.iter().map(|s| s.len()).max().unwrap_or(2);
        let k = selected_indices.len();
        let mut flat_cand_ids = vec![PAD_TOKEN_ID; k * max_len];
        let mut flat_cand_mask = vec![0_i64; k * max_len];
        for (row, seq) in cand_seqs.iter().enumerate() {
            let offset = row * max_len;
            for (col, &tok) in seq.iter().enumerate() {
                flat_cand_ids[offset + col] = tok;
                flat_cand_mask[offset + col] = 1;
            }
        }

        let base_pos = selected_indices.iter().position(|&i| i == 0).unwrap_or(0) as i64;
        let full_logits = if let Some(unified) = &mut self.unified_runtime {
            unified.score_candidates(
                &prefix_ids,
                &mut prefix_mask,
                &flat_cand_ids,
                &mut flat_cand_mask,
                &mut features,
                k,
                max_len,
                18,
                base_pos,
            )?
        } else if let Some(split) = &mut self.split_runtime {
            let cache_hit = split
                .cache
                .as_ref()
                .is_some_and(|c| c.prefix_ids == prefix_ids);
            if !cache_hit {
                let encoded = split.prefix_rt.run_prefix_encoder(
                    &mut prefix_ids,
                    &mut prefix_mask,
                    split.dims,
                )?;
                split.cache = Some(encoded);
            }
            let cached = split.cache.as_mut().unwrap();
            split.cand_rt.run_candidate_scorer(
                &mut prefix_mask,
                cached,
                split.dims,
                &mut flat_cand_ids,
                &mut flat_cand_mask,
                &mut features,
                k,
                max_len,
                18,
                base_pos,
            )?
        } else {
            self.runtime
                .as_mut()
                .ok_or("shared decision runtime unavailable")?
                .run_shared_decision(
                    &mut prefix_ids,
                    &mut prefix_mask,
                    &mut flat_cand_ids,
                    &mut flat_cand_mask,
                    &mut features,
                    k,
                    max_len,
                    18,
                    base_pos,
                )?
        };
        Ok(full_logits[..k].to_vec())
    }

    pub fn evaluate_decision_with_gap(
        &mut self,
        request: &Request,
        candidates: &[Candidate],
        metadata: &[CandidateMetadata],
    ) -> Result<(Vec<usize>, DecisionTier, f32), String> {
        validate_model_scope(request)?;
        if candidates.len() <= 1 {
            return Ok((
                (0..candidates.len()).collect(),
                DecisionTier::KeepBaseline,
                f32::INFINITY,
            ));
        }
        let selected = prune_shared_candidates(candidates, self.gate.max_candidates);
        let scores = self.score_selected_candidates(request, candidates, metadata, &selected)?;
        if scores.is_empty() || scores.iter().any(|s| !s.is_finite()) {
            return Err("non-finite shared-decision logits".into());
        }

        let base_local = selected.iter().position(|&i| i == 0).unwrap_or(0);
        let mut best_local = 0usize;
        for (i, &s) in scores.iter().enumerate() {
            if s > scores[best_local] {
                best_local = i;
            }
        }

        let temp = self.gate.temperature.max(1e-3);
        let max_scaled = scores
            .iter()
            .map(|&s| s / temp)
            .fold(f32::NEG_INFINITY, f32::max);
        let exp_sum: f32 = scores
            .iter()
            .map(|&s| ((s / temp) - max_scaled).exp())
            .sum();
        let p_best = (((scores[best_local] / temp) - max_scaled).exp()) / exp_sum.max(1e-12);
        let margin = scores[best_local] - scores[base_local];

        let promote = best_local != base_local
            && margin >= self.gate.min_margin
            && p_best >= self.gate.min_prob;

        let mut ranked_local: Vec<usize> = (0..scores.len()).collect();
        ranked_local.sort_by(|&a, &b| {
            scores[b]
                .partial_cmp(&scores[a])
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| selected[a].cmp(&selected[b]))
        });
        let top12_gap = if ranked_local.len() >= 2 {
            scores[ranked_local[0]] - scores[ranked_local[1]]
        } else {
            f32::INFINITY
        };

        let mut order: Vec<usize> = Vec::with_capacity(candidates.len());
        let mut used = vec![false; candidates.len()];
        let mut push_orig = |orig: usize| {
            if orig < candidates.len() && !used[orig] {
                used[orig] = true;
                order.push(orig);
            }
        };

        let tier = if promote {
            for &loc in &ranked_local {
                push_orig(selected[loc]);
            }
            DecisionTier::AutoApplyTop1
        } else {
            // Safety gate keeps Mozc baseline at 1st, while still ranking 2nd..K by AI score.
            push_orig(0);
            for &loc in &ranked_local {
                push_orig(selected[loc]);
            }
            DecisionTier::KeepBaseline
        };
        for i in 0..candidates.len() {
            push_orig(i);
        }
        Ok((order, tier, top12_gap))
    }

    pub fn evaluate_decision(
        &mut self,
        request: &Request,
        candidates: &[Candidate],
        metadata: &[CandidateMetadata],
    ) -> Result<(Vec<usize>, DecisionTier), String> {
        let (order, tier, _) = self.evaluate_decision_with_gap(request, candidates, metadata)?;
        Ok((order, tier))
    }

    pub fn refine_segments_once(
        &mut self,
        request: &Request,
        segments: &[SegmentChoice],
        budget: Duration,
        cancellation: &CancellationToken,
    ) -> Result<Option<String>, String> {
        if segments.len() < 2 || self.gate.refine_segments == 0 || self.gate.refine_top_m <= 1 {
            return Ok(None);
        }
        let target_indices = select_ambiguous_segments(segments, self.gate.refine_segments);
        if target_indices.is_empty() {
            return Ok(None);
        }
        let start = std::time::Instant::now();
        let baseline_text: String = segments
            .iter()
            .filter_map(|s| s.options.first().map(|o| o.text.as_str()))
            .collect();
        let mut chosen_idx = vec![0usize; segments.len()];

        for seg_i in target_indices {
            if cancellation.is_cancelled() {
                return Err("superseded request".into());
            }
            if start.elapsed() >= budget {
                break;
            }
            let seg = &segments[seg_i];
            let opt_count = seg.options.len().min(self.gate.refine_top_m);
            if opt_count <= 1 {
                continue;
            }
            let prefix_str: String = (0..seg_i)
                .filter_map(|j| {
                    segments[j]
                        .options
                        .get(chosen_idx[j])
                        .map(|o| o.text.as_str())
                })
                .collect();
            let suffix_str: String = ((seg_i + 1)..segments.len())
                .filter_map(|j| {
                    segments[j]
                        .options
                        .get(chosen_idx[j])
                        .map(|o| o.text.as_str())
                })
                .collect();

            let mut syn_cands: Vec<Candidate> = Vec::with_capacity(opt_count + 1);
            let mut syn_meta: Vec<CandidateMetadata> = Vec::with_capacity(opt_count + 1);
            let mut local_map: Vec<Option<usize>> = Vec::with_capacity(opt_count + 1);

            // Always put Mozc baseline at index 0 for score_selected_candidates
            syn_cands.push(Candidate {
                text: baseline_text.clone(),
                source: "mozc_normal".into(),
            });
            syn_meta.push(CandidateMetadata {
                candidate_id: 0,
                original_reading: request.reading.clone(),
                candidate_reading: request.reading.clone(),
                edit_kind: EditKind::Exact,
                mozc_rank: Some(0),
                mozc_cost: None,
            });
            local_map.push(None);

            for (local_idx, opt) in seg.options.iter().take(opt_count).enumerate() {
                let mut full =
                    String::with_capacity(prefix_str.len() + opt.text.len() + suffix_str.len());
                full.push_str(&prefix_str);
                full.push_str(&opt.text);
                full.push_str(&suffix_str);
                if full.chars().count() > 128 || full.chars().any(char::is_control) {
                    continue;
                }
                if let Some(pos) = syn_cands.iter().position(|c| c.text == full) {
                    if local_map[pos].is_none() {
                        local_map[pos] = Some(local_idx);
                    }
                    continue;
                }
                let cid = syn_cands.len() as u32;
                syn_cands.push(Candidate {
                    text: full,
                    source: "mozc_normal".into(),
                });
                syn_meta.push(CandidateMetadata {
                    candidate_id: cid,
                    original_reading: request.reading.clone(),
                    candidate_reading: request.reading.clone(),
                    edit_kind: EditKind::Exact,
                    mozc_rank: Some(local_idx as u32),
                    mozc_cost: None,
                });
                local_map.push(Some(local_idx));
            }

            let valid_options = local_map.iter().filter(|m| m.is_some()).count();
            if valid_options <= 1 {
                continue;
            }
            let selected: Vec<usize> = (0..syn_cands.len()).collect();
            let scores =
                self.score_selected_candidates(request, &syn_cands, &syn_meta, &selected)?;
            let mut best_local = chosen_idx[seg_i];
            let mut best_score = f32::NEG_INFINITY;
            for (idx, &score) in scores.iter().enumerate() {
                if let Some(local_idx) = local_map[idx] {
                    if score.is_finite() && score > best_score {
                        best_score = score;
                        best_local = local_idx;
                    }
                }
            }
            chosen_idx[seg_i] = best_local;
        }

        let refined: String = segments
            .iter()
            .enumerate()
            .filter_map(|(j, s)| s.options.get(chosen_idx[j]).map(|o| o.text.as_str()))
            .collect();
        if refined.is_empty()
            || refined == baseline_text
            || refined.chars().count() > 128
            || refined.chars().any(char::is_control)
        {
            return Ok(None);
        }
        Ok(Some(refined))
    }
}

pub fn select_ambiguous_segments(segments: &[SegmentChoice], max_segs: usize) -> Vec<usize> {
    let mut scored: Vec<(i64, usize)> = Vec::new();
    for (i, seg) in segments.iter().enumerate() {
        if seg.options.len() <= 1 {
            continue;
        }
        let mut delta = match (seg.options[0].cost, seg.options[1].cost) {
            (Some(c0), Some(c1)) => i64::from(c1) - i64::from(c0),
            _ => 10_000,
        };
        if seg.reading.chars().count() <= 1 {
            delta += 3_000;
        }
        scored.push((delta, i));
    }
    scored.sort_by_key(|&(delta, idx)| (delta, idx));
    let mut chosen: Vec<usize> = scored
        .into_iter()
        .take(max_segs)
        .map(|(_, idx)| idx)
        .collect();
    chosen.sort_unstable();
    chosen
}

impl Reranker for SharedDecisionOnnxReranker {
    fn name(&self) -> &'static str {
        self.model_label
    }

    fn rerank_with_segments(
        &mut self,
        request: &Request,
        candidates: &[Candidate],
        metadata: &[CandidateMetadata],
        segments: &[SegmentChoice],
        budget: Duration,
        cancellation: &CancellationToken,
    ) -> Result<Vec<Candidate>, String> {
        if cancellation.is_cancelled() {
            return Err("superseded request".into());
        }
        let start = std::time::Instant::now();
        // 1. Score the initial K-candidate lattice pool first (this also warms the Prefix KV cache).
        let (initial_order, _, top12_gap) =
            self.evaluate_decision_with_gap(request, candidates, metadata)?;
        if cancellation.is_cancelled() {
            return Err("superseded request".into());
        }

        // 2. Adaptive refinement: only refine multi-segment inputs when the initial pool is uncertain.
        let adaptive_skip = top12_gap >= 3.0;
        let reserve = if self.unified_runtime.is_some() || self.split_runtime.is_some() {
            Duration::from_millis(55)
        } else {
            Duration::from_millis(120)
        }
        .min(budget / 3);
        let remaining = budget.saturating_sub(start.elapsed());
        let refine_budget = remaining.saturating_sub(reserve);

        let refined = if !adaptive_skip
            && self.gate.refine_segments > 0
            && segments.len() >= 2
            && !refine_budget.is_zero()
        {
            self.refine_segments_once(request, segments, refine_budget, cancellation)?
        } else {
            None
        };
        if cancellation.is_cancelled() {
            return Err("superseded request".into());
        }

        if let Some(ref_text) = refined {
            if let Some(existing_pos) = candidates.iter().position(|c| c.text == ref_text) {
                if existing_pos < self.gate.max_candidates {
                    // Already scored inside the initial K-candidate pool!
                    return Ok(initial_order
                        .into_iter()
                        .map(|i| candidates[i].clone())
                        .collect());
                }
                // Existing candidate lay beyond max_candidates (e.g. rank 32); protect it and re-arbitrate (KV cache hit!).
                let mut aug_cands = candidates.to_vec();
                if existing_pos > 0 && aug_cands[existing_pos].source != "user_dictionary" {
                    aug_cands[existing_pos].source = "mozc_segment_refined".into();
                }
                let (order, _) = self.evaluate_decision(request, &aug_cands, metadata)?;
                if cancellation.is_cancelled() {
                    return Err("superseded request".into());
                }
                return Ok(order.into_iter().map(|i| candidates[i].clone()).collect());
            } else {
                let mut aug_cands = candidates.to_vec();
                let mut aug_meta = metadata.to_vec();
                let base_cost = metadata.first().and_then(|m| m.mozc_cost);
                let new_id = aug_cands.len() as u32;
                aug_cands.push(Candidate {
                    text: ref_text,
                    source: "mozc_segment_refined".into(),
                });
                if aug_meta.len() == candidates.len() {
                    aug_meta.push(CandidateMetadata {
                        candidate_id: new_id,
                        original_reading: request.reading.clone(),
                        candidate_reading: request.reading.clone(),
                        edit_kind: EditKind::Exact,
                        mozc_rank: Some(1),
                        mozc_cost: base_cost,
                    });
                }
                let (order, _) = self.evaluate_decision(request, &aug_cands, &aug_meta)?;
                if cancellation.is_cancelled() {
                    return Err("superseded request".into());
                }
                return Ok(order.into_iter().map(|i| aug_cands[i].clone()).collect());
            }
        }

        Ok(initial_order
            .into_iter()
            .map(|i| candidates[i].clone())
            .collect())
    }

    fn rank(
        &mut self,
        request: &Request,
        candidates: &[Candidate],
        _budget: Duration,
    ) -> Result<Vec<usize>, String> {
        let (order, _) = self.evaluate_decision(request, candidates, &[])?;
        Ok(order)
    }

    fn rank_with_metadata(
        &mut self,
        request: &Request,
        candidates: &[Candidate],
        metadata: &[CandidateMetadata],
        _budget: Duration,
        cancellation: &CancellationToken,
    ) -> Result<Vec<usize>, String> {
        if cancellation.is_cancelled() {
            return Err("superseded request".into());
        }
        let (order, _) = self.evaluate_decision(request, candidates, metadata)?;
        if cancellation.is_cancelled() {
            return Err("superseded request".into());
        }
        Ok(order)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::InputKind;

    #[test]
    fn rank_prior_demotes_lower_rank_without_changing_legacy_configs() {
        let req = Request {
            reading: "せんこう".into(),
            context: "大学の".into(),
            kind: InputKind::Normal,
            private: false,
        };
        let cands: Vec<_> = ["選考", "専攻"]
            .into_iter()
            .map(|text| Candidate {
                text: text.into(),
                source: "external_ime".into(),
            })
            .collect();
        let meta: Vec<_> = (0..2)
            .map(|i| CandidateMetadata {
                candidate_id: i,
                original_reading: req.reading.clone(),
                candidate_reading: req.reading.clone(),
                mozc_rank: Some(i * 9),
                ..Default::default()
            })
            .collect();
        let legacy = DecisionConfig::default();
        let (_, _, scores) = apply_decision_policy(&req, &cands, &meta, &[0.0, 2.0], &legacy);
        assert_eq!(scores, vec![0.0, 2.0]);
        let mut ranked = legacy.clone();
        ranked.mozc_rank_weight = 1.0;
        let (order, tier, _) = apply_decision_policy(&req, &cands, &meta, &[0.0, 2.0], &ranked);
        assert_eq!(order, vec![0, 1]);
        assert_eq!(tier, DecisionTier::KeepBaseline);
        let mut old = serde_json::to_value(&legacy).unwrap();
        old.as_object_mut().unwrap().remove("mozc_rank_weight");
        assert_eq!(
            serde_json::from_value::<DecisionConfig>(old).unwrap(),
            legacy
        );
    }

    #[test]
    fn diff_input_handles_unicode_insertions_and_deletions() {
        let req = Request {
            reading: "まえあと".into(),
            context: String::new(),
            kind: InputKind::Normal,
            private: false,
        };
        for (baseline, text, expected) in [
            ("前後", "前😀後", "前《😀》後"),
            ("前😀後", "前後", "前《》後"),
            ("a", "b", "《b》"),
        ] {
            let c = Candidate {
                text: text.into(),
                source: "external_ime".into(),
            };
            let (_, passage) = format_diff_reranker_pair(&req, &c, None, baseline);
            assert!(passage.starts_with(expected));
        }
    }

    #[test]
    fn decision_policy_separates_auto_apply_suggest_and_keep() {
        let req = Request {
            reading: "かっこう".into(),
            context: String::new(),
            kind: InputKind::Normal,
            private: false,
        };
        let candidates = vec![
            Candidate {
                text: "格好".into(),
                source: "mozc".into(),
            },
            Candidate {
                text: "学校".into(),
                source: "typo_correction".into(),
            },
            Candidate {
                text: "カッコウ".into(),
                source: "mozc".into(),
            },
        ];
        let meta = vec![
            CandidateMetadata {
                candidate_id: 0,
                original_reading: "かっこう".into(),
                candidate_reading: "かっこう".into(),
                edit_kind: EditKind::Exact,
                mozc_rank: Some(0),
                mozc_cost: Some(4000),
            },
            CandidateMetadata {
                candidate_id: 1,
                original_reading: "かっこう".into(),
                candidate_reading: "がっこう".into(),
                edit_kind: EditKind::Dakuten,
                mozc_rank: Some(1),
                mozc_cost: Some(3800),
            },
            CandidateMetadata {
                candidate_id: 2,
                original_reading: "かっこう".into(),
                candidate_reading: "かっこう".into(),
                edit_kind: EditKind::Exact,
                mozc_rank: Some(2),
                mozc_cost: Some(4500),
            },
        ];
        let cfg = DecisionConfig::default();
        let reordered_candidates = vec![
            candidates[1].clone(),
            candidates[0].clone(),
            candidates[2].clone(),
        ];
        let reordered_meta = vec![meta[1].clone(), meta[0].clone(), meta[2].clone()];
        let (kept, tier, _) = apply_decision_policy(
            &req,
            &reordered_candidates,
            &reordered_meta,
            &[-10.0, 2.0, -10.0],
            &cfg,
        );
        assert_eq!(tier, DecisionTier::KeepBaseline);
        assert_eq!(kept, vec![1, 0, 2]);

        // 1. Neutral context: 学校 has slightly higher raw logit (+0.8), but because "かっこう" -> "格好"
        // is a valid exact-reading word, it must NOT overwrite #1; it stays at #2 (SuggestAtSecond).
        let (order_neutral, tier_neutral, _) =
            apply_decision_policy(&req, &candidates, &meta, &[0.5, 1.3, -0.5], &cfg);
        assert_eq!(tier_neutral, DecisionTier::SuggestAtSecond);
        assert_eq!(order_neutral, vec![0, 1, 2]);

        // 2. Strong school context: 学校 has overwhelming neural score (+3.5 vs 0.1) -> AutoApplyTop1,
        // and keeps "格好" at #2 for 1-key recovery.
        let (order_school, tier_school, _) =
            apply_decision_policy(&req, &candidates, &meta, &[0.1, 3.5, -1.0], &cfg);
        assert_eq!(tier_school, DecisionTier::AutoApplyTop1);
        assert_eq!(order_school, vec![1, 0, 2]);

        // 3. Same-reading homophone promotion: カッコウ has strong ornithology context (+2.8 vs 0.2).
        let mut req_bird = req.clone();
        req_bird.context = "森で鳴く鳥の".into();
        let (order_bird, tier_bird, _) =
            apply_decision_policy(&req_bird, &candidates, &meta, &[0.2, -1.0, 2.8], &cfg);
        assert_eq!(tier_bird, DecisionTier::AutoApplyTop1);
        assert_eq!(order_bird[0], 2);
    }

    #[test]
    fn shared_decision_pruning_preserves_baseline_and_user_dictionary() {
        let mut cands = Vec::new();
        for i in 0..20 {
            cands.push(Candidate {
                text: format!("候補{i}"),
                source: if i == 15 || i == 18 {
                    "user_dictionary".into()
                } else {
                    "mozc_lattice".into()
                },
            });
        }
        let selected = prune_shared_candidates(&cands, 8);
        assert_eq!(selected.len(), 8);
        assert_eq!(selected[0], 0);
        assert!(selected.contains(&15));
        assert!(selected.contains(&18));
        // Relative order is preserved
        assert!(selected.windows(2).all(|w| w[0] < w[1]));
    }

    #[test]
    fn shared_decision_splits_history_and_before_sentences() {
        let (h1, b1) = split_context_into_history_and_before("美容院で切る");
        assert!(h1.is_empty());
        assert_eq!(b1, "美容院で切る");

        let (h2, b2) =
            split_context_into_history_and_before("今日は美容院に行った。さっきからとても長い");
        assert_eq!(h2, vec!["今日は美容院に行った。"]);
        assert_eq!(b2, "さっきからとても長い");
    }

    #[test]
    fn shared_decision_selects_most_ambiguous_segments_in_order() {
        use crate::SegmentOption;
        let segs = vec![
            SegmentChoice {
                reading: "を".into(),
                options: vec![
                    SegmentOption {
                        text: "を".into(),
                        cost: Some(1000),
                    },
                    SegmentOption {
                        text: "ヲ".into(),
                        cost: Some(1500),
                    },
                ],
            },
            SegmentChoice {
                reading: "こうせい".into(),
                options: vec![
                    SegmentOption {
                        text: "構成".into(),
                        cost: Some(3000),
                    },
                    SegmentOption {
                        text: "校正".into(),
                        cost: Some(3200),
                    },
                ],
            },
            SegmentChoice {
                reading: "する".into(),
                options: vec![SegmentOption {
                    text: "する".into(),
                    cost: Some(1000),
                }],
            },
            SegmentChoice {
                reading: "いぎ".into(),
                options: vec![
                    SegmentOption {
                        text: "意義".into(),
                        cost: Some(4000),
                    },
                    SegmentOption {
                        text: "異議".into(),
                        cost: Some(4100),
                    },
                ],
            },
        ];
        // seg 3 delta=100, seg 1 delta=200, seg 0 delta=500+3000=3500, seg 2 skipped (1 option)
        let picked = select_ambiguous_segments(&segs, 2);
        assert_eq!(picked, vec![1, 3]);
    }

    #[test]
    fn shared_decision_pruning_preserves_segment_refined() {
        let mut cands = Vec::new();
        for i in 0..20 {
            cands.push(Candidate {
                text: format!("候補{i}"),
                source: if i == 19 {
                    "mozc_segment_refined".into()
                } else {
                    "mozc_lattice".into()
                },
            });
        }
        let selected = prune_shared_candidates(&cands, 8);
        assert_eq!(selected.len(), 8);
        assert_eq!(selected[0], 0);
        assert!(selected.contains(&19));
    }

    #[test]
    fn f16_to_f32_converts_normals_zeros_and_subnormals() {
        assert_eq!(f16_to_f32(0x0000), 0.0);
        assert!(f16_to_f32(0x8000).is_sign_negative() && f16_to_f32(0x8000) == 0.0);
        assert_eq!(f16_to_f32(0x3C00), 1.0);
        assert_eq!(f16_to_f32(0xC000), -2.0);
        assert_eq!(f16_to_f32(0x3555).to_bits(), 0.33325195_f32.to_bits());
        // Smallest positive subnormal: 2^-24 = 5.9604645e-8
        assert!((f16_to_f32(0x0001) - 2.0_f32.powi(-24)).abs() < 1e-12);
        // Largest normal f16: 65504.0
        assert_eq!(f16_to_f32(0x7BFF), 65504.0);
    }

    #[test]
    fn mmap_embedding_table_fp16_roundtrip_and_oob_safety() {
        let dir = std::env::temp_dir().join(format!("kaeru_emb_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("embeddings.kaeru_emb");
        let mut buf = Vec::new();
        buf.extend_from_slice(EMB_MAGIC);
        buf.extend_from_slice(&3u32.to_le_bytes()); // vocab_size=3
        buf.extend_from_slice(&2u32.to_le_bytes()); // hidden_size=2
        buf.extend_from_slice(&EMB_DTYPE_FP16.to_le_bytes());
        buf.extend_from_slice(&[0u8; 12]);
        // row 0: [1.0, -2.0], row 1: [0.5, 0.0], row 2: [2.0, -0.5]
        for bits in [0x3C00u16, 0xC000, 0x3800, 0x0000, 0x4000, 0xB800] {
            buf.extend_from_slice(&bits.to_le_bytes());
        }
        std::fs::write(&path, &buf).unwrap();

        let table = MmapEmbeddingTable::open(&path).unwrap();
        let mut out = Vec::new();
        table.lookup_into(&[2, 1, 999, -5], &mut out);
        assert_eq!(out, vec![2.0, -0.5, 0.5, 0.0, 1.0, -2.0, 1.0, -2.0]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn compact_unigram_tokenizer_handles_binary_search_viterbi_and_byte_fallback() {
        let dir = std::env::temp_dir().join(format!("kaeru_tok_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("tokenizer.json");
        // Include >10 children under 'あ' to exercise binary_search_by_key branch as well as linear scan.
        let mut vocab = vec![
            serde_json::json!(["<unk>", 0.0]),
            serde_json::json!(["<s>", 0.0]),
            serde_json::json!(["</s>", 0.0]),
            serde_json::json!(["<pad>", 0.0]),
            serde_json::json!(["あ", -4.0]),
            serde_json::json!(["い", -4.0]),
            serde_json::json!(["あい", -1.5]),
            serde_json::json!(["▁", -3.0]),
            serde_json::json!(["<0xF0>", -10.0]),
            serde_json::json!(["<0x9F>", -10.0]),
            serde_json::json!(["<0x98>", -10.0]),
            serde_json::json!(["<0x80>", -10.0]),
        ];
        for ch in ['か', 'き', 'く', 'け', 'こ', 'さ', 'し', 'す', 'せ', 'そ', 'た'] {
            vocab.push(serde_json::json!([format!("あ{ch}"), -1.0]));
        }
        let doc = serde_json::json!({
            "added_tokens": [
                {"id": 1, "content": "<s>", "special": true},
                {"id": 2, "content": "</s>", "special": true},
                {"id": 3, "content": "<pad>", "special": true}
            ],
            "model": {
                "type": "Unigram",
                "unk_id": 0,
                "vocab": vocab
            }
        });
        std::fs::write(&path, serde_json::to_string(&doc).unwrap()).unwrap();

        let tok = UnigramTokenizer::from_file(&path).unwrap();
        // Should pick merged "あい" (id 6) over "あ"+"い", and "あそ" via binary search (>8 children)
        assert_eq!(tok.encode_single("あい あそ"), vec![6, 7, 21]);
        // Emoji '😀' (F0 9F 98 80) falls back to byte tokens 8,9,10,11
        assert_eq!(tok.encode_single("😀"), vec![8, 9, 10, 11]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
