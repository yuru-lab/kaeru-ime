//! Zero-copy mmap-friendly Apache-2.0 binary lexicon readers (`KRUKLX01` and `KRUVOC01`).
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
#[cfg(unix)]
use std::fs::File;
use std::path::Path;
use std::sync::OnceLock;

/// A multi-word expression is a completion, not a single morpheme for typo scoring.
pub(crate) const EXPRESSION: u8 = 10;

const EMBEDDED_EXTRA_DICT_TSV: &str = include_str!("../../../data/extra_dict.tsv");

#[derive(Default)]
pub(crate) struct LatinEntry {
    pub readings: Vec<&'static str>,
    acronym: bool,
    pub has_longer: bool,
}

pub(crate) fn is_latin_acronym(surface: &str) -> bool {
    latin_entry(surface).is_some_and(|entry| entry.acronym)
}

pub(crate) fn latin_entry(surface: &str) -> Option<&'static LatinEntry> {
    if !surface.starts_with(|c| crate::reading_cursor::normalize_width(c).is_ascii_alphabetic()) {
        return None;
    }
    let key: String = surface
        .chars()
        .map(|c| crate::reading_cursor::normalize_width(c).to_ascii_lowercase())
        .collect();
    extra_dict_overlay().latin.get(&key)
}

#[derive(Clone, Copy)]
struct ExtraWord {
    surface: &'static str,
    cost: i16,
    pos_cat: u8,
}

struct ExtraDictOverlay {
    latin: HashMap<String, LatinEntry>,
    exact: HashMap<&'static str, Vec<ExtraWord>>,
    sorted: Vec<(&'static str, ExtraWord)>,
}

fn extra_dict_overlay() -> &'static ExtraDictOverlay {
    static OVERLAY: OnceLock<ExtraDictOverlay> = OnceLock::new();
    OVERLAY.get_or_init(|| {
        let mut latin: HashMap<String, LatinEntry> = HashMap::new();
        let mut exact: HashMap<&'static str, Vec<ExtraWord>> = HashMap::new();
        let mut sorted: Vec<(&'static str, ExtraWord)> = Vec::new();
        for line in EMBEDDED_EXTRA_DICT_TSV.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let mut cols = trimmed.split('\t');
            let Some(reading) = cols.next().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            let Some(surface) = cols.next().map(str::trim).filter(|s| !s.is_empty()) else {
                continue;
            };
            // Keep native Japanese words ranked ahead of ASCII acronyms (e.g. `あい` -> `愛` before `AI`),
            // while giving Japanese compounds (e.g. `たんかんじ` -> `単漢字`) a clean common-word cost.
            let cost: i16 = if surface.is_ascii() { 6800 } else { 5200 };
            let list = exact.entry(reading).or_default();
            if !list.iter().any(|w| w.surface == surface) {
                let pos_cat = match cols.next() {
                    Some("verb") => 3,
                    Some("expression") => EXPRESSION,
                    _ => 0,
                };
                let word = ExtraWord { surface, cost, pos_cat };
                list.push(word);
                sorted.push((reading, word));
                if surface.is_ascii() && surface.as_bytes()[0].is_ascii_alphabetic() {
                    let key = surface.to_ascii_lowercase();
                    for end in 1..key.len() {
                        latin.entry(key[..end].to_owned()).or_default().has_longer = true;
                    }
                    let entry = latin.entry(key).or_default();
                    entry.acronym |= surface.bytes().all(|b| b.is_ascii_uppercase());
                    if !entry.readings.contains(&reading) {
                        entry.readings.push(reading);
                    }
                }
            }
        }
        sorted.sort_unstable_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.cost.cmp(&b.1.cost)));
        ExtraDictOverlay {
            exact,
            sorted,
            latin,
        }
    })
}

#[test]
fn latin_dictionary_entries_work_in_both_directions_without_external_assets() {
    let mut kanji = b"KRUKLX01".to_vec();
    kanji.resize(24, 0);
    let table = KanjiReadingsTable::from_bytes(kanji).unwrap();
    let aligner = crate::reading_cursor::ReadingAligner::new(&table, None);
    let mut vocab = b"KRUVOC01".to_vec();
    vocab.resize(24, 0);
    let trie = VocabTrie::from_bytes(vocab).unwrap();

    for &(reading, ExtraWord { surface, .. }) in &extra_dict_overlay().sorted {
        if surface.is_ascii() {
            let entries = trie.exact_lookup(reading, usize::MAX);
            assert!(
                entries.iter().any(|entry| entry.surface == surface),
                "missing {reading} → {surface} in {entries:?}"
            );
            let report = aligner.verify_surface(reading, &surface.to_ascii_lowercase(), 0);
            assert_eq!(report.penalty, 0.04, "{surface} → {reading}: {report:?}");
        }
    }
}

#[cfg(windows)]
mod win_mmap {
    use std::ffi::c_void;
    use std::fs::File;
    use std::os::windows::io::AsRawHandle;
    use std::path::Path;

    const PAGE_READONLY: u32 = 0x02;
    const FILE_MAP_READ: u32 = 0x0004;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileMappingW(
            hfile: *mut c_void,
            lpattributes: *const c_void,
            flprotect: u32,
            dwmaximumsizehigh: u32,
            dwmaximumsizelow: u32,
            lpname: *const u16,
        ) -> *mut c_void;
        fn MapViewOfFile(
            hfilemappingobject: *mut c_void,
            dwdesiredaccess: u32,
            dwfileoffsethigh: u32,
            dwfileoffsetlow: u32,
            dwnumberofbytestomap: usize,
        ) -> *mut c_void;
        fn UnmapViewOfFile(lpbaseaddress: *const c_void) -> i32;
        fn CloseHandle(hobject: *mut c_void) -> i32;
    }

    pub(super) struct WinMapping {
        mapping: *mut c_void,
        ptr: *const u8,
        len: usize,
    }

    impl WinMapping {
        pub(super) fn open(path: &Path) -> Result<Self, String> {
            let file =
                File::open(path).map_err(|e| format!("failed to open {}: {e}", path.display()))?;
            let len_u64 = file
                .metadata()
                .map_err(|e| format!("metadata {}: {e}", path.display()))?
                .len();
            let len = usize::try_from(len_u64)
                .ok()
                .filter(|&n| n <= isize::MAX as usize)
                .ok_or_else(|| format!("lexicon too large to map: {}", path.display()))?;
            if len == 0 {
                return Err(format!("empty lexicon file: {}", path.display()));
            }
            // SAFETY: `file` is a valid open read-only handle; passing 0, 0 maps the full file.
            // The mapping object keeps the kernel section alive after `file` is closed.
            let mapping = unsafe {
                CreateFileMappingW(
                    file.as_raw_handle(),
                    std::ptr::null(),
                    PAGE_READONLY,
                    0,
                    0,
                    std::ptr::null(),
                )
            };
            if mapping.is_null() {
                return Err(format!(
                    "CreateFileMappingW failed for {}: {}",
                    path.display(),
                    std::io::Error::last_os_error()
                ));
            }
            // SAFETY: `mapping` is a valid PAGE_READONLY mapping of at least `len` bytes.
            let view = unsafe { MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, len) };
            if view.is_null() {
                let err = std::io::Error::last_os_error();
                // SAFETY: `mapping` is non-null and owned exclusively here.
                unsafe {
                    CloseHandle(mapping);
                }
                return Err(format!("MapViewOfFile failed for {}: {err}", path.display()));
            }
            Ok(Self {
                mapping,
                ptr: view as *const u8,
                len,
            })
        }

        #[inline]
        pub(super) fn as_slice(&self) -> &[u8] {
            // SAFETY: `ptr` points to a valid read-only mapped view of `len` bytes for `self`'s lifetime.
            unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
        }
    }

    impl Drop for WinMapping {
        fn drop(&mut self) {
            // SAFETY: `ptr` and `mapping` were returned by MapViewOfFile / CreateFileMappingW.
            unsafe {
                UnmapViewOfFile(self.ptr as *const c_void);
                CloseHandle(self.mapping);
            }
        }
    }

    pub(super) enum WinBlob {
        Mapped(WinMapping),
        Owned(Vec<u8>),
    }
}

/// Read-only memory-mapped file (Unix `mmap` + Windows `CreateFileMappingW`/`MapViewOfFile`).
pub struct MmapBlob {
    #[cfg(unix)]
    ptr: *mut libc::c_void,
    #[cfg(unix)]
    len: usize,
    #[cfg(windows)]
    inner: win_mmap::WinBlob,
    #[cfg(not(any(unix, windows)))]
    buf: Vec<u8>,
}

// Safety: read-only immutable mapping backed by kernel page cache.
unsafe impl Send for MmapBlob {}
unsafe impl Sync for MmapBlob {}

impl MmapBlob {
    pub fn open(path: &Path) -> Result<Self, String> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let file =
                File::open(path).map_err(|e| format!("failed to open {}: {e}", path.display()))?;
            let len_u64 = file
                .metadata()
                .map_err(|e| format!("metadata {}: {e}", path.display()))?
                .len();
            let len = usize::try_from(len_u64)
                .ok()
                .filter(|&n| n <= isize::MAX as usize)
                .ok_or_else(|| format!("lexicon too large to map: {}", path.display()))?;
            if len == 0 {
                return Err(format!("empty lexicon file: {}", path.display()));
            }
            let ptr = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    len,
                    libc::PROT_READ,
                    libc::MAP_SHARED,
                    file.as_raw_fd(),
                    0,
                )
            };
            if ptr == libc::MAP_FAILED {
                return Err(format!("mmap failed for {}", path.display()));
            }
            Ok(Self { ptr, len })
        }
        #[cfg(windows)]
        {
            Ok(Self {
                inner: win_mmap::WinBlob::Mapped(win_mmap::WinMapping::open(path)?),
            })
        }
        #[cfg(not(any(unix, windows)))]
        {
            let buf =
                std::fs::read(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
            if buf.is_empty() {
                return Err(format!("empty lexicon file: {}", path.display()));
            }
            Ok(Self { buf })
        }
    }

    pub fn from_vec(data: Vec<u8>) -> Result<Self, String> {
        #[cfg(unix)]
        {
            if data.is_empty() {
                return Err("empty blob".into());
            }
            let len = data.len();
            let ptr = unsafe {
                libc::mmap(
                    std::ptr::null_mut(),
                    len,
                    libc::PROT_READ | libc::PROT_WRITE,
                    libc::MAP_PRIVATE | libc::MAP_ANONYMOUS,
                    -1,
                    0,
                )
            };
            if ptr == libc::MAP_FAILED {
                return Err("anonymous mmap failed".into());
            }
            unsafe {
                std::ptr::copy_nonoverlapping(data.as_ptr(), ptr as *mut u8, len);
                libc::mprotect(ptr, len, libc::PROT_READ);
            }
            Ok(Self { ptr, len })
        }
        #[cfg(windows)]
        {
            if data.is_empty() {
                return Err("empty blob".into());
            }
            Ok(Self {
                inner: win_mmap::WinBlob::Owned(data),
            })
        }
        #[cfg(not(any(unix, windows)))]
        {
            if data.is_empty() {
                return Err("empty blob".into());
            }
            Ok(Self { buf: data })
        }
    }

    #[inline]
    pub fn as_slice(&self) -> &[u8] {
        #[cfg(unix)]
        unsafe {
            std::slice::from_raw_parts(self.ptr as *const u8, self.len)
        }
        #[cfg(windows)]
        match &self.inner {
            win_mmap::WinBlob::Mapped(m) => m.as_slice(),
            win_mmap::WinBlob::Owned(b) => b,
        }
        #[cfg(not(any(unix, windows)))]
        {
            &self.buf
        }
    }
}

impl Drop for MmapBlob {
    fn drop(&mut self) {
        #[cfg(unix)]
        unsafe {
            if !self.ptr.is_null() && self.len > 0 {
                libc::munmap(self.ptr, self.len);
            }
        }
    }
}

#[inline]
fn read_u16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}
#[inline]
fn read_i16(b: &[u8], off: usize) -> i16 {
    i16::from_le_bytes([b[off], b[off + 1]])
}
#[inline]
fn read_u32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}
#[inline]
fn read_i32(b: &[u8], off: usize) -> i32 {
    i32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

/// Apache-2.0 SudachiDict-derived single-kanji & multi-char jukujikun reading table (`KRUKLX01`).
pub struct KanjiReadingsTable {
    blob: MmapBlob,
    num_single: usize,
    num_multi: usize,
    single_off: usize,
    multi_off: usize,
    pool_off: usize,
    pool_len: usize,
}

impl KanjiReadingsTable {
    pub fn open(path: &Path) -> Result<Self, String> {
        Self::from_blob(MmapBlob::open(path)?)
    }

    pub fn from_bytes(data: Vec<u8>) -> Result<Self, String> {
        Self::from_blob(MmapBlob::from_vec(data)?)
    }

    fn from_blob(blob: MmapBlob) -> Result<Self, String> {
        let b = blob.as_slice();
        if b.len() < 24 || &b[0..8] != b"KRUKLX01" {
            return Err("invalid KRUKLX01 magic".into());
        }
        let num_single = read_u32(b, 8) as usize;
        let num_multi = read_u32(b, 12) as usize;
        let pool_len = read_u32(b, 16) as usize;
        let single_off = 24;
        let multi_off = single_off + num_single * 12;
        let pool_off = multi_off + num_multi * 12;
        if pool_off + pool_len > b.len() {
            return Err("truncated KRUKLX01 file".into());
        }
        Ok(Self {
            blob,
            num_single,
            num_multi,
            single_off,
            multi_off,
            pool_off,
            pool_len,
        })
    }

    pub fn single_count(&self) -> usize {
        self.num_single
    }

    pub fn multi_count(&self) -> usize {
        self.num_multi
    }

    /// Visits every `(kanji_char, rank_ordered_readings)` stored in `KRUKLX01`.
    /// Used by `TankanjiIndex` to construct an O(1) exhaustive `reading -> all single kanji` reverse index.
    pub fn for_each_single(&self, mut f: impl FnMut(char, usize, &str)) {
        let b = self.blob.as_slice();
        for idx in 0..self.num_single {
            let rec = self.single_off + idx * 12;
            let cp = read_u32(b, rec);
            let Some(ch) = char::from_u32(cp) else {
                continue;
            };
            let off = read_u32(b, rec + 4) as usize;
            let len = read_u32(b, rec + 8) as usize;
            for (rank, rd) in self
                .pool_str(off, len)
                .split('\0')
                .filter(|s| !s.is_empty())
                .enumerate()
            {
                f(ch, rank, rd);
            }
        }
    }

    #[inline]
    fn pool_str(&self, off: usize, len: usize) -> &str {
        if off + len > self.pool_len {
            return "";
        }
        let slice = &self.blob.as_slice()[self.pool_off + off..self.pool_off + off + len];
        std::str::from_utf8(slice).unwrap_or("")
    }

    /// Returns all known hiragana readings for a single kanji character.
    pub fn single_readings(&self, ch: char) -> Vec<&str> {
        let target = ch as u32;
        let b = self.blob.as_slice();
        let mut lo = 0usize;
        let mut hi = self.num_single;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let cp = read_u32(b, self.single_off + mid * 12);
            if cp < target {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo < self.num_single {
            let rec = self.single_off + lo * 12;
            if read_u32(b, rec) == target {
                let off = read_u32(b, rec + 4) as usize;
                let len = read_u32(b, rec + 8) as usize;
                return self
                    .pool_str(off, len)
                    .split('\0')
                    .filter(|s| !s.is_empty())
                    .collect();
            }
        }
        Vec::new()
    }

    #[inline]
    fn multi_surface_bytes(&self, idx: usize) -> &[u8] {
        let b = self.blob.as_slice();
        let rec = self.multi_off + idx * 12;
        let soff = read_u32(b, rec) as usize;
        let slen = read_u16(b, rec + 4) as usize;
        if soff + slen > self.pool_len {
            return &[];
        }
        &b[self.pool_off + soff..self.pool_off + soff + slen]
    }

    /// Returns readings for a multi-char surface (jukujikun, foreign/ASCII brand, compound stem).
    pub fn multi_readings(&self, surface: &str) -> Vec<&str> {
        let key = surface.as_bytes();
        let mut lo = 0usize;
        let mut hi = self.num_multi;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.multi_surface_bytes(mid) < key {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo < self.num_multi && self.multi_surface_bytes(lo) == key {
            let b = self.blob.as_slice();
            let rec = self.multi_off + lo * 12;
            let rlen = read_u16(b, rec + 6) as usize;
            let roff = read_u32(b, rec + 8) as usize;
            return self
                .pool_str(roff, rlen)
                .split('\0')
                .filter(|s| !s.is_empty())
                .collect();
        }
        Vec::new()
    }

    /// Returns true if any multi-char entry strictly longer than `prefix` starts with `prefix`.
    pub fn has_longer_multi_prefix(&self, prefix: &str) -> bool {
        if prefix.is_empty() {
            return false;
        }
        let key = prefix.as_bytes();
        let mut lo = 0usize;
        let mut hi = self.num_multi;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.multi_surface_bytes(mid) < key {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        for idx in lo..self.num_multi.min(lo + 2) {
            let sb = self.multi_surface_bytes(idx);
            if sb.starts_with(key) && sb.len() > key.len() {
                return true;
            }
            if !sb.starts_with(key) {
                break;
            }
        }
        false
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LexiconEntry {
    pub surface: String,
    pub cost: i16,
    pub pos_cat: u8,
    pub flags: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrefixEntry {
    pub reading: String,
    pub surface: String,
    pub cost: i16,
    pub pos_cat: u8,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LatticeEdge {
    pub start_char: usize,
    pub end_char: usize,
    pub surface: String,
    pub cost: i16,
    pub pos_cat: u8,
    pub flags: u8,
}

pub trait LexiconProvider: Send + Sync {
    fn exact_lookup(&self, reading: &str, limit: usize) -> Vec<LexiconEntry>;
    fn prefix_lookup(&self, reading_prefix: &str, limit: usize) -> Vec<PrefixEntry>;
    fn lattice_edges(&self, reading: &str) -> Vec<LatticeEdge>;
}

/// Compact mmap-friendly CSR Trie (`KRUVOC01`) derived from Apache-2.0 SudachiDict.
pub struct VocabTrie {
    blob: MmapBlob,
    num_nodes: usize,
    num_edges: usize,
    num_entries: usize,
    nodes_off: usize,
    edges_off: usize,
    entries_off: usize,
    pool_off: usize,
    pool_len: usize,
}

impl VocabTrie {
    pub fn open(path: &Path) -> Result<Self, String> {
        Self::from_blob(MmapBlob::open(path)?)
    }

    pub fn from_bytes(data: Vec<u8>) -> Result<Self, String> {
        Self::from_blob(MmapBlob::from_vec(data)?)
    }

    fn from_blob(blob: MmapBlob) -> Result<Self, String> {
        let b = blob.as_slice();
        if b.len() < 24 || &b[0..8] != b"KRUVOC01" {
            return Err("invalid KRUVOC01 magic".into());
        }
        let num_nodes = read_u32(b, 8) as usize;
        let num_edges = read_u32(b, 12) as usize;
        let num_entries = read_u32(b, 16) as usize;
        let pool_len = read_u32(b, 20) as usize;
        let nodes_off = 24usize;
        let edges_off = num_nodes
            .checked_mul(16)
            .and_then(|n| nodes_off.checked_add(n))
            .ok_or_else(|| "KRUVOC01 node table overflow".to_string())?;
        let entries_off = num_edges
            .checked_mul(8)
            .and_then(|n| edges_off.checked_add(n))
            .ok_or_else(|| "KRUVOC01 edge table overflow".to_string())?;
        let pool_off = num_entries
            .checked_mul(12)
            .and_then(|n| entries_off.checked_add(n))
            .ok_or_else(|| "KRUVOC01 entry table overflow".to_string())?;
        let total = pool_off
            .checked_add(pool_len)
            .ok_or_else(|| "KRUVOC01 pool size overflow".to_string())?;
        if total > b.len() {
            return Err("truncated KRUVOC01 file".into());
        }
        Ok(Self {
            blob,
            num_nodes,
            num_edges,
            num_entries,
            nodes_off,
            edges_off,
            entries_off,
            pool_off,
            pool_len,
        })
    }

    #[inline]
    fn node_fields(&self, node: usize) -> (usize, usize, usize, usize, i32) {
        if node >= self.num_nodes {
            return (0, 0, 0, 0, i32::MAX);
        }
        let b = self.blob.as_slice();
        let o = self.nodes_off + node * 16;
        let edge_start = read_u32(b, o) as usize;
        let raw_edge_count = read_u16(b, o + 4) as usize;
        let raw_entry_count = read_u16(b, o + 6) as usize;
        let entry_start = read_u32(b, o + 8) as usize;
        let best_cost = read_i32(b, o + 12);
        let edge_count = if edge_start <= self.num_edges {
            raw_edge_count.min(self.num_edges - edge_start)
        } else {
            0
        };
        let entry_count = if entry_start <= self.num_entries {
            raw_entry_count.min(self.num_entries - entry_start)
        } else {
            0
        };
        (edge_start, edge_count, entry_count, entry_start, best_cost)
    }

    #[inline]
    fn step(&self, node: usize, ch: char) -> Option<usize> {
        let (edge_start, edge_count, _, _, _) = self.node_fields(node);
        if edge_count == 0 {
            return None;
        }
        let target = ch as u32;
        let b = self.blob.as_slice();
        if edge_count <= 8 {
            for i in 0..edge_count {
                let eo = self.edges_off + (edge_start + i) * 8;
                let ec = read_u32(b, eo);
                if ec == target {
                    let child = read_u32(b, eo + 4) as usize;
                    return (child < self.num_nodes).then_some(child);
                }
                if ec > target {
                    return None;
                }
            }
            None
        } else {
            let mut lo = 0usize;
            let mut hi = edge_count;
            while lo < hi {
                let mid = lo + (hi - lo) / 2;
                let eo = self.edges_off + (edge_start + mid) * 8;
                let ec = read_u32(b, eo);
                if ec < target {
                    lo = mid + 1;
                } else {
                    hi = mid;
                }
            }
            if lo < edge_count {
                let eo = self.edges_off + (edge_start + lo) * 8;
                if read_u32(b, eo) == target {
                    let child = read_u32(b, eo + 4) as usize;
                    return (child < self.num_nodes).then_some(child);
                }
            }
            None
        }
    }

    #[inline]
    pub(crate) fn read_entry_ref(&self, idx: usize) -> (&str, i16, u8, u8) {
        if idx >= self.num_entries {
            return ("", i16::MAX, 0, 0);
        }
        let b = self.blob.as_slice();
        let o = self.entries_off + idx * 12;
        let soff = read_u32(b, o) as usize;
        let slen = read_u16(b, o + 4) as usize;
        let cost = read_i16(b, o + 6);
        let pos_cat = b[o + 8];
        let flags = b[o + 9];
        let surface = match soff.checked_add(slen) {
            Some(end) if end <= self.pool_len => {
                std::str::from_utf8(&b[self.pool_off + soff..self.pool_off + end]).unwrap_or("")
            }
            _ => "",
        };
        (surface, cost, pos_cat, flags)
    }

    /// Visit all reading prefixes of `text` stored in this mmap trie without allocating.
    /// Yields `(width_chars, entry_start, entry_count)`.
    pub(crate) fn visit_prefixes_raw(
        &self,
        text: &str,
        mut visit: impl FnMut(usize, usize, usize),
    ) {
        if self.num_nodes == 0 {
            return;
        }
        let mut node = 0usize;
        let mut width = 0usize;
        for ch in text.chars() {
            let Some(next) = self.step(node, ch) else {
                break;
            };
            node = next;
            width += 1;
            let (_, _, entry_count, entry_start, _) = self.node_fields(node);
            if entry_count > 0 {
                visit(width, entry_start, entry_count);
            }
        }
    }

    #[inline]
    fn read_entry(&self, idx: usize) -> LexiconEntry {
        let (surface, cost, pos_cat, flags) = self.read_entry_ref(idx);
        LexiconEntry {
            surface: surface.to_string(),
            cost,
            pos_cat,
            flags,
        }
    }

    fn walk(&self, s: &str) -> Option<usize> {
        if self.num_nodes == 0 {
            return None;
        }
        let mut cur = 0usize;
        for ch in s.chars() {
            cur = self.step(cur, ch)?;
        }
        Some(cur)
    }
}

impl LexiconProvider for VocabTrie {
    fn exact_lookup(&self, reading: &str, limit: usize) -> Vec<LexiconEntry> {
        let mut out = if let Some(node) = self.walk(reading) {
            let (_, _, entry_count, entry_start, _) = self.node_fields(node);
            let n = entry_count.min(limit);
            let mut v = Vec::with_capacity(n);
            for i in 0..n {
                v.push(self.read_entry(entry_start + i));
            }
            v
        } else {
            Vec::new()
        };
        if let Some(extras) = extra_dict_overlay().exact.get(reading) {
            for &ExtraWord { surface: surf, cost, pos_cat } in extras {
                if !out.iter().any(|e| e.surface == surf) {
                    out.push(LexiconEntry {
                        surface: surf.to_string(),
                        cost,
                        pos_cat,
                        flags: 0,
                    });
                }
            }
            out.sort_by_key(|e| e.cost);
            out.truncate(limit);
        }
        out
    }

    fn prefix_lookup(&self, reading_prefix: &str, limit: usize) -> Vec<PrefixEntry> {
        if reading_prefix.is_empty() || limit == 0 {
            return Vec::new();
        }
        let mut results: Vec<PrefixEntry> = Vec::with_capacity(limit * 2);
        if let Some(start_node) = self.walk(reading_prefix) {
            let (_, _, _, _, bc) = self.node_fields(start_node);
            let mut heap: BinaryHeap<(Reverse<i32>, usize, String)> = BinaryHeap::new();
            heap.push((Reverse(bc), start_node, reading_prefix.to_string()));

            let mut expanded = 0usize;
            let max_expansions = (limit * 24).clamp(64, 512);
            let b = self.blob.as_slice();

            while let Some((_, node, path)) = heap.pop() {
                expanded += 1;
                let (edge_start, edge_count, entry_count, entry_start, _) = self.node_fields(node);
                if entry_count > 0 {
                    // Retain an attested kana spelling even when two variants cost less.
                    for i in 0..entry_count {
                        let e = self.read_entry(entry_start + i);
                        if i >= 2 && !(e.pos_cat == 5 && e.surface == path) {
                            continue;
                        }
                        if !e.surface.is_empty() && !results.iter().any(|r| r.surface == e.surface) {
                            results.push(PrefixEntry {
                                reading: path.clone(),
                                surface: e.surface,
                                cost: e.cost,
                                pos_cat: e.pos_cat,
                            });
                        }
                    }
                }
                if expanded >= max_expansions || results.len() >= limit * 3 {
                    break;
                }
                for i in 0..edge_count {
                    let eo = self.edges_off + (edge_start + i) * 8;
                    let ch_u32 = read_u32(b, eo);
                    let child = read_u32(b, eo + 4) as usize;
                    if let Some(ch) = char::from_u32(ch_u32) {
                        let (_, _, _, _, cbc) = self.node_fields(child);
                        let mut next_path = path.clone();
                        next_path.push(ch);
                        heap.push((Reverse(cbc), child, next_path));
                    }
                }
            }
        }
        let overlay = extra_dict_overlay();
        let idx = overlay.sorted.partition_point(|(r, _)| *r < reading_prefix);
        for &(r, ExtraWord { surface: surf, cost, pos_cat }) in &overlay.sorted[idx..] {
            if !r.starts_with(reading_prefix) {
                break;
            }
            if !results.iter().any(|e| e.surface == surf) {
                results.push(PrefixEntry {
                    reading: r.to_string(),
                    surface: surf.to_string(),
                    cost,
                    pos_cat,
                });
            }
        }
        results.sort_by_key(|r| (r.cost, r.reading.len()));
        results.truncate(limit);
        results
    }

    fn lattice_edges(&self, reading: &str) -> Vec<LatticeEdge> {
        self.edges_with_limit(reading, 12)
    }
}

impl VocabTrie {
    pub(crate) fn edges_with_limit(&self, reading: &str, limit: usize) -> Vec<LatticeEdge> {
        let chars: Vec<char> = reading.chars().collect();
        let n = chars.len();
        let mut edges = Vec::new();
        if n == 0 {
            return edges;
        }
        if self.num_nodes > 0 {
            for start in 0..n {
                let mut node = 0usize;
                for (offset, &ch) in chars[start..].iter().enumerate() {
                    let Some(next) = self.step(node, ch) else {
                        break;
                    };
                    node = next;
                    let (_, _, entry_count, entry_start, _) = self.node_fields(node);
                    if entry_count > 0 {
                        let end = start + offset + 1;
                        for i in 0..entry_count.min(limit) {
                            let e = self.read_entry(entry_start + i);
                            if !e.surface.is_empty() {
                                edges.push(LatticeEdge {
                                    start_char: start,
                                    end_char: end,
                                    surface: e.surface,
                                    cost: e.cost,
                                    pos_cat: e.pos_cat,
                                    flags: e.flags,
                                });
                            }
                        }
                    }
                }
            }
        }
        let overlay = extra_dict_overlay();
        let char_bytes: Vec<usize> = reading
            .char_indices()
            .map(|(bi, _)| bi)
            .chain(std::iter::once(reading.len()))
            .collect();
        for start in 0..n {
            for end in (start + 1)..=n.min(start + 16) {
                let span = &reading[char_bytes[start]..char_bytes[end]];
                if let Some(extras) = overlay.exact.get(span) {
                    for &ExtraWord { surface: surf, cost, pos_cat } in extras {
                        if !edges.iter().any(|e| {
                            e.start_char == start && e.end_char == end && e.surface == surf
                        }) {
                            edges.push(LatticeEdge {
                                start_char: start,
                                end_char: end,
                                surface: surf.to_string(),
                                cost,
                                pos_cat,
                                flags: 0,
                            });
                        }
                    }
                }
            }
        }
        edges
    }
}

/// Shared clean filter rejecting corrupted mixed-kana/digit SudachiDict artifacts.
pub(crate) fn is_noisy_lexicon_surface(surface: &str, reading: &str) -> bool {
    if surface.is_empty() {
        return true;
    }
    let mut has_kata = false;
    let mut has_hira = false;
    let mut has_kanji = false;
    let mut has_digit = false;
    for c in surface.chars() {
        if ('\u{30A1}'..='\u{30F6}').contains(&c) {
            has_kata = true;
        } else if ('\u{3041}'..='\u{3096}').contains(&c) {
            has_hira = true;
        } else if crate::reading_cursor::is_kanji(c) {
            has_kanji = true;
        } else if c.is_ascii_digit() || ('０'..='９').contains(&c) {
            has_digit = true;
        }
    }
    if has_kata && has_hira && !has_kanji {
        return true;
    }
    if surface.contains('ヰ') || surface.contains('ヱ') || surface.contains('〼') {
        return true;
    }
    if has_digit
        && !reading
            .chars()
            .any(|c| c.is_ascii_digit() || ('０'..='９').contains(&c))
    {
        return true;
    }
    false
}

#[test]
fn lexicon_filter_rejects_corrupted_kana_and_unrequested_digits() {
    for surface in ["", "かナ", "ヰ", "3日", "３日"] {
        assert!(is_noisy_lexicon_surface(surface, "かな"), "{surface:?}");
    }
    for (surface, reading) in [("静かな", "しずかな"), ("３日", "３にち"), ("カナ", "かな")]
    {
        assert!(!is_noisy_lexicon_surface(surface, reading), "{surface:?}");
    }
}

#[test]
fn mmap_blob_open_maps_file_and_rejects_empty() {
    let dir = std::env::temp_dir().join(format!(
        "kaeru-mmap-test-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let empty = dir.join("empty.klex");
    std::fs::write(&empty, b"").unwrap();
    assert!(MmapBlob::open(&empty).is_err());

    let payload = b"KRUVOC01_test_payload_for_read_only_mmap";
    let valid = dir.join("valid.klex");
    std::fs::write(&valid, payload).unwrap();
    {
        let blob = MmapBlob::open(&valid).unwrap();
        assert_eq!(blob.as_slice(), payload);
    }
    // Dropping MmapBlob must release any OS file mapping handle so removal succeeds on Windows.
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn corrupt_vocab_trie_never_panics_on_bad_indices_or_offsets() {
    // 2 nodes, 2 edges, 2 entries, 2-byte pool with invalid UTF-8 and out-of-range indices.
    let mut buf = Vec::new();
    buf.extend_from_slice(b"KRUVOC01");
    buf.extend_from_slice(&2u32.to_le_bytes()); // num_nodes
    buf.extend_from_slice(&2u32.to_le_bytes()); // num_edges
    buf.extend_from_slice(&2u32.to_le_bytes()); // num_entries
    buf.extend_from_slice(&2u32.to_le_bytes()); // pool_len

    // Node 0: edge_start=0, edge_count=99 (clamped to 2), entry_count=0, entry_start=0
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&99u16.to_le_bytes());
    buf.extend_from_slice(&0u16.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&0i32.to_le_bytes());

    // Node 1: edge_start=999 (OOB), edge_count=5, entry_count=99 (clamped), entry_start=0
    buf.extend_from_slice(&999u32.to_le_bytes());
    buf.extend_from_slice(&5u16.to_le_bytes());
    buf.extend_from_slice(&99u16.to_le_bytes());
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&0i32.to_le_bytes());

    // Edge 0: 'あ' -> child 1 (valid)
    buf.extend_from_slice(&('あ' as u32).to_le_bytes());
    buf.extend_from_slice(&1u32.to_le_bytes());
    // Edge 1: 'い' -> child 999 (OOB child must return None)
    buf.extend_from_slice(&('い' as u32).to_le_bytes());
    buf.extend_from_slice(&999u32.to_le_bytes());

    // Entry 0: invalid UTF-8 in pool [0..2]
    buf.extend_from_slice(&0u32.to_le_bytes());
    buf.extend_from_slice(&2u16.to_le_bytes());
    buf.extend_from_slice(&100i16.to_le_bytes());
    buf.extend_from_slice(&[1, 0, 0, 0]);
    // Entry 1: OOB pool offset (u32::MAX)
    buf.extend_from_slice(&u32::MAX.to_le_bytes());
    buf.extend_from_slice(&10u16.to_le_bytes());
    buf.extend_from_slice(&100i16.to_le_bytes());
    buf.extend_from_slice(&[1, 0, 0, 0]);

    // Pool: 2 invalid UTF-8 bytes
    buf.extend_from_slice(&[0xFF, 0xFE]);

    let trie = VocabTrie::from_bytes(buf).unwrap();
    assert!(trie.step(0, 'い').is_none());
    assert_eq!(trie.step(0, 'あ'), Some(1));
    assert!(trie.step(1, 'あ').is_none());
    assert_eq!(trie.read_entry_ref(0).0, "");
    assert_eq!(trie.read_entry_ref(1).0, "");
    assert_eq!(trie.read_entry_ref(99).0, "");
    let mut visited = 0usize;
    trie.visit_prefixes_raw("あい", |_, _, _| visited += 1);
    assert_eq!(visited, 1);
    assert!(trie.edges_with_limit("あい", usize::MAX).iter().all(|e| !e.surface.is_empty()));
}
