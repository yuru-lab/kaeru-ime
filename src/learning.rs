//! One word aggregate per (normalized reading, surface), plus links between adjacent words.
//! The order on disk is lexical, never the order of the commits.
use crate::{
    config::{CompoundSuggestion, UserConfig},
    dictionary::normalize,
    vault, Candidate, InputKind, Request,
};
use kaeru_engine::{frecency_score, personal::is_secret_like_string, BigramRecord};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{mpsc, Arc, Mutex},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const MAX_WORDS: usize = 5000;
const MAX_LINKS: usize = 1024;
const INVALID: &str = "学習データを検証できません。上書きせず保管庫を確認してください。";
const STALE: &str = "学習データが変更されました。一覧を開き直してください。";
type Pair = (String, String);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Word {
    reading: String,
    surface: String,
    count: u32,
    last_used_unix: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Link {
    from: usize,
    to: usize,
    count: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    dismissed: bool,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Data {
    version: u64,
    epoch: u64,
    words: Vec<Word>,
    links: Vec<Link>,
}
#[derive(Serialize)]
pub struct LearningView {
    pub version: u64,
    pub words: Vec<WordView>,
}
#[derive(Serialize)]
pub struct WordView {
    pub reading: String,
    pub surface: String,
    pub count: u32,
    pub last_used_unix: u64,
    pub next: Vec<NextWord>,
}
#[derive(Serialize)]
pub struct NextWord {
    pub surface: String,
    pub count: u32,
}

pub fn learning_path_for(config: &Path) -> PathBuf {
    config.with_file_name("vault").join("learning")
}
fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub fn is_excluded_from_learning(r: &Request, text: &str) -> bool {
    r.private
        || r.kind != InputKind::Normal
        || is_secret_like_string(&r.reading)
        || is_secret_like_string(text)
}
fn valid_word(r: &str, s: &str) -> bool {
    !r.is_empty()
        && !s.is_empty()
        && r.chars().count() <= 12
        && s.chars().count() <= 8
        && !is_secret_like_string(r)
        && !is_secret_like_string(s)
        && !s.contains(['、', '。', '！', '？', '\n'])
}
impl Word {
    fn pair(&self) -> (&str, &str) {
        (&self.reading, &self.surface)
    }
}
impl Data {
    fn decode(bytes: Option<&[u8]>) -> Result<Self, String> {
        let Some(bytes) = bytes else {
            return Ok(Self::default());
        };
        let data: Self = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
        if data.words.len() > MAX_WORDS
            || data.links.len() > MAX_LINKS
            || data.words.iter().any(|w| {
                w.count == 0
                    || !valid_word(&w.reading, &w.surface)
                    || normalize(&w.reading) != w.reading
            })
            || data.words.windows(2).any(|w| w[0].pair() >= w[1].pair())
            || data.links.iter().any(|l| {
                l.from >= data.words.len()
                    || l.to >= data.words.len()
                    || l.from == l.to
                    || l.count == 0
            })
            || data
                .links
                .windows(2)
                .any(|l| (l[0].from, l[0].to) >= (l[1].from, l[1].to))
        {
            return Err(INVALID.into());
        }
        Ok(data)
    }
    fn read(path: &Path) -> Result<Self, String> {
        Self::decode(vault::read(path)?.as_deref())
    }
    fn change(
        path: &Path,
        f: impl FnOnce(&mut Self) -> Result<(), String>,
    ) -> Result<Self, String> {
        vault::update(path, |bytes| {
            let mut data = Self::decode(bytes)?;
            f(&mut data)?;
            data.version = data.version.checked_add(1).ok_or(INVALID)?;
            let raw = serde_json::to_vec(&data).map_err(|_| INVALID)?;
            Ok((raw, data))
        })
    }
    fn find(&self, r: &str, s: &str) -> Result<usize, usize> {
        self.words.binary_search_by(|w| w.pair().cmp(&(r, s)))
    }
    fn remove(&mut self, index: usize) {
        self.words.remove(index);
        self.links.retain_mut(|l| {
            if l.from == index || l.to == index {
                return false;
            }
            l.from -= usize::from(l.from > index);
            l.to -= usize::from(l.to > index);
            true
        });
    }
    fn insert(&mut self, (reading, surface): Pair, count: u32, now: u64) {
        match self.find(&reading, &surface) {
            Ok(i) => {
                let w = &mut self.words[i];
                w.count = w.count.saturating_add(count);
                w.last_used_unix = w.last_used_unix.max(now);
            }
            Err(i) => {
                for l in &mut self.links {
                    l.from += usize::from(l.from >= i);
                    l.to += usize::from(l.to >= i)
                }
                self.words.insert(
                    i,
                    Word {
                        reading,
                        surface,
                        count,
                        last_used_unix: now,
                    },
                );
            }
        }
    }
    fn link(&mut self, from: usize, to: usize, count: u32) {
        if from == to
            || self.words[from].surface == self.words[to].surface
            || kaeru_engine::should_break_chain(&self.words[from].surface)
        {
            return;
        }
        match self
            .links
            .binary_search_by_key(&(from, to), |l| (l.from, l.to))
        {
            Ok(i) => self.links[i].count = self.links[i].count.saturating_add(count),
            Err(i) => self.links.insert(
                i,
                Link {
                    from,
                    to,
                    count,
                    dismissed: false,
                },
            ),
        }
    }
    fn trim(&mut self, limit: usize, now: u64) {
        while self.words.len() > limit {
            let i = self
                .words
                .iter()
                .enumerate()
                .min_by(|(_, a), (_, b)| {
                    frecency_score(a.count, a.last_used_unix, now).total_cmp(&frecency_score(
                        b.count,
                        b.last_used_unix,
                        now,
                    ))
                })
                .unwrap()
                .0;
            self.remove(i)
        }
        while self.links.len() > MAX_LINKS {
            let i = self
                .links
                .iter()
                .enumerate()
                .min_by_key(|(_, l)| l.count)
                .unwrap()
                .0;
            self.links.remove(i);
        }
    }
    fn apply(&mut self, change: &Change) -> Result<(), String> {
        match change {
            Change::Learn {
                words,
                prev,
                now,
                limit,
            } => {
                for w in words {
                    self.insert(w.clone(), 1, *now)
                }
                if let ([word], Some(prev)) = (words.as_slice(), prev) {
                    if let (Ok(from), Ok(to)) =
                        (self.find(&prev.0, &prev.1), self.find(&word.0, &word.1))
                    {
                        self.link(from, to, 1);
                    }
                }
                self.trim(*limit, *now);
            }
            Change::Delete(r, s) => {
                let i = self.find(r, s).map_err(|_| STALE)?;
                self.remove(i);
                self.revoke()?;
            }
            Change::Reset => {
                self.words.clear();
                self.links.clear();
                self.revoke()?;
            }
        }
        Ok(())
    }
    fn revoke(&mut self) -> Result<(), String> {
        self.epoch = self.epoch.checked_add(1).ok_or(INVALID)?;
        Ok(())
    }
    fn view(&self) -> LearningView {
        let mut words: Vec<_> = self
            .words
            .iter()
            .map(|w| WordView {
                reading: w.reading.clone(),
                surface: w.surface.clone(),
                count: w.count,
                last_used_unix: w.last_used_unix,
                next: Vec::new(),
            })
            .collect();
        for l in &self.links {
            words[l.from].next.push(NextWord {
                surface: self.words[l.to].surface.clone(),
                count: l.count,
            })
        }
        for w in &mut words {
            w.next.sort_by_key(|n| std::cmp::Reverse(n.count))
        }
        words.sort_by_key(|w| std::cmp::Reverse((w.count, w.last_used_unix)));
        LearningView {
            version: self.version,
            words,
        }
    }
}
pub fn load_learning(config: &Path) -> Result<LearningView, String> {
    Ok(Data::read(&learning_path_for(config))?.view())
}
fn edit(config: &Path, version: u64, change: Change) -> Result<(), String> {
    Data::change(&learning_path_for(config), |d| {
        if d.version != version {
            return Err(STALE.into());
        }
        d.apply(&change)
    })
    .map(|_| ())
    .inspect_err(|_| crate::diag_log::Store::Learning.write_failed(crate::diag_log::Cause::Vault))
}
pub fn delete_word(
    config: &Path,
    version: u64,
    reading: &str,
    surface: &str,
) -> Result<(), String> {
    edit(
        config,
        version,
        Change::Delete(normalize(reading), surface.trim().into()),
    )
}
pub fn reset_learning(config: &Path, version: u64) -> Result<(), String> {
    edit(config, version, Change::Reset)
}
pub fn damage(config: &Path) -> Option<vault::Damage> {
    vault::damage(&learning_path_for(config))
}
/// Discard learning that can no longer be decrypted.
/// Store an empty snapshot: a missing file would stop learning until old history is imported again.
pub fn recreate(config: &Path, expected: vault::Damage) -> Result<(), String> {
    let empty = serde_json::to_vec(&Data::default()).map_err(|_| INVALID)?;
    vault::recreate(&learning_path_for(config), expected, &empty)
        .inspect_err(|_| crate::diag_log::Store::Learning.write_failed(crate::diag_log::Cause::Vault))
}
fn compound(d: &Data, l: &Link) -> Option<CompoundSuggestion> {
    let a = &d.words[l.from];
    let b = &d.words[l.to];
    if l.dismissed
        || !is_noun_compound_part(&a.reading, &a.surface)
        || !is_noun_compound_part(&b.reading, &b.surface)
    {
        return None;
    }
    Some(CompoundSuggestion {
        reading: format!("{}{}", a.reading, b.reading),
        surface: format!("{}{}", a.surface, b.surface),
        count: l.count,
        last_seen_unix: a.last_used_unix.max(b.last_used_unix),
    })
}
pub fn suggestions(
    config_path: &Path,
    cfg: &UserConfig,
) -> Result<Vec<CompoundSuggestion>, String> {
    if cfg.private_enabled || !cfg.suggest_compounds {
        return Ok(vec![]);
    }
    let d = Data::read(&learning_path_for(config_path))?;
    let mut excluded = cfg.active_dictionary_set();
    let mut out: Vec<_> = d
        .links
        .iter()
        .filter_map(|l| compound(&d, l))
        .filter(|c| excluded.insert((c.reading.clone(), c.surface.clone())))
        .collect();
    out.sort_by_key(|s| std::cmp::Reverse((s.count, s.last_seen_unix)));
    out.truncate(cfg.suggestion_limit);
    Ok(out)
}
pub fn dismiss_suggestion(config_path: &Path, reading: &str, surface: &str) -> Result<(), String> {
    Data::change(&learning_path_for(config_path), |d| {
        let ids: Vec<_> = d
            .links
            .iter()
            .enumerate()
            .filter_map(|(i, l)| {
                compound(d, l)
                    .filter(|c| c.reading == reading && c.surface == surface)
                    .map(|_| i)
            })
            .collect();
        if ids.is_empty() {
            return Err(STALE.into());
        }
        for i in ids {
            d.links[i].dismissed = true
        }
        Ok(())
    })
    .map(|_| ())
}
// Read-only importer. Never consult this file while converting or after initialization.
#[derive(Deserialize)]
struct Legacy {
    version: u32,
    entries: Vec<LegacyWord>,
    #[serde(default)]
    bigrams: Vec<BigramRecord>,
}
#[derive(Deserialize)]
struct LegacyWord {
    reading: String,
    surface: String,
    count: u32,
    #[serde(default)]
    last_used_unix: u64,
}
fn legacy(config: &Path) -> Result<Option<(Data, usize, String)>, String> {
    let path = config.with_file_name("history.json");
    if !path.try_exists().map_err(|_| INVALID)?
        || learning_path_for(config)
            .try_exists()
            .map_err(|_| INVALID)?
    {
        return Ok(None);
    }
    let meta = fs::symlink_metadata(&path).map_err(|_| INVALID)?;
    if !meta.is_file() || meta.len() > 8 * 1024 * 1024 {
        return Err(INVALID.into());
    }
    use sha2::{Digest, Sha256};
    let source = fs::read(path).map_err(|_| INVALID)?;
    let fingerprint = format!("{:x}", Sha256::digest(&source));
    let old: Legacy = serde_json::from_slice(&source).map_err(|_| INVALID)?;
    if !(1..=2).contains(&old.version)
        || old.entries.len() > MAX_WORDS
        || old.bigrams.len() > MAX_LINKS
    {
        return Err(INVALID.into());
    }
    let mut excluded = 0;
    let mut d = Data::default();
    let dict = crate::dictionary::Dictionary::demo();
    for w in old.entries {
        let r = normalize(&w.reading);
        let s = w.surface.trim();
        if w.count > 0
            && valid_word(&r, s)
            && (dict.contains_word(&r, s) || is_noun_compound_part(&r, s) && s.chars().count() == 1)
        {
            d.insert((r, s.to_owned()), w.count, w.last_used_unix);
        } else {
            excluded += 1;
        }
    }
    for b in old.bigrams {
        if b.count == 0 {
            continue;
        }
        let mut starts = d
            .words
            .iter()
            .enumerate()
            .filter(|(_, w)| w.surface == b.prev_surface);
        if let (Some((from, _)), None, Ok(to)) = (
            starts.next(),
            starts.next(),
            d.find(&normalize(&b.reading), &b.surface),
        ) {
            d.link(from, to, b.count)
        }
    }

    Ok(Some((d, excluded, fingerprint)))
}
pub type ImportPreview = (usize, usize, usize, String);
pub fn preview_import(config: &Path) -> Result<Option<ImportPreview>, String> {
    Ok(legacy(config)?.map(|(d, n, hash)| (d.words.len(), n, d.links.len(), hash)))
}
pub fn import_legacy(config: &Path, expected: &str) -> Result<(), String> {
    let (mut d, _, hash) = legacy(config)?.ok_or(STALE)?;
    if hash != expected {
        return Err(STALE.into());
    }
    d.version = 1;
    d.epoch = 1;
    vault::update(&learning_path_for(config), |old| {
        if old.is_some() {
            return Err(STALE.into());
        }
        Ok((serde_json::to_vec(&d).map_err(|_| INVALID)?, ()))
    })
}

enum Change {
    Learn {
        words: Vec<Pair>,
        prev: Option<Pair>,
        now: u64,
        limit: usize,
    },
    Delete(String, String),
    Reset,
}
pub(crate) type Revocation = Arc<std::sync::atomic::AtomicBool>;
struct Job {
    revoked: Revocation,
    epoch: u64,
    change: Change,
}
#[derive(Default)]
struct Publications {
    // One token per queued or in-flight change, in channel order.
    pending: std::collections::VecDeque<Revocation>,
    refresh: bool,
    update: Option<Result<Data, String>>,
}
struct Writer {
    tx: Option<mpsc::SyncSender<Job>>,
    updates: Arc<Mutex<Publications>>,
    worker: Option<thread::JoinHandle<()>>,
}
impl Drop for Writer {
    fn drop(&mut self) {
        self.tx.take();
        if let Some(t) = self.worker.take() {
            let _ = t.join();
        }
    }
}
fn stamp(path: &Path) -> Option<(SystemTime, u64)> {
    let meta = fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}
impl Job {
    fn allowed(&self) -> bool {
        !self.revoked.load(std::sync::atomic::Ordering::Acquire)
    }
}

// Rebuild a mixed batch from the authenticated base when a field is revoked
// during encryption. Never replay a delta over a settings reset.
fn publish(path: &Path, generation: u64, jobs: &mut Vec<Job>) -> Result<(Data, bool), String> {
    // Always lock settings before learning. Even a quick Private ON/OFF changes the generation.
    vault::with_snapshot(&path.with_file_name("settings"), |settings, current| {
        if current != generation
            || settings
                .map(serde_json::from_slice::<UserConfig>)
                .transpose()
                .map_err(|_| INVALID)?
                .is_some_and(|cfg| cfg.private_enabled)
        {
            return Err(STALE.into());
        }
        publish_batch(path, jobs)
    })
}

fn publish_batch(path: &Path, jobs: &mut Vec<Job>) -> Result<(Data, bool), String> {
    let mut changed = false;
    loop {
        let n = jobs.len();
        jobs.retain(Job::allowed);
        changed |= jobs.len() != n;
        if jobs.is_empty() {
            return Ok((Data::read(path)?, true));
        }
        let result = vault::update_if(
            path,
            &serde_json::to_vec(&Data::default()).map_err(|_| INVALID)?,
            |bytes| {
                let mut d = Data::decode(bytes)?;
                for job in jobs.iter() {
                    if job.epoch != d.epoch {
                        return Err(STALE.into());
                    }
                    d.apply(&job.change)?;
                }
                d.version = d.version.checked_add(1).ok_or(INVALID)?;
                Ok((serde_json::to_vec(&d).map_err(|_| INVALID)?, d))
            },
            || jobs.iter().all(Job::allowed),
        );
        match result {
            Err(e) if e == vault::REVOKED => continue,
            Err(e) if e == STALE => return Ok((Data::read(path)?, true)),
            other => return other.map(|d| (d, changed)),
        }
    }
}

impl Writer {
    fn start(path: PathBuf, generation: u64, initial: Option<(SystemTime, u64)>) -> Self {
        let (tx, rx) = mpsc::sync_channel::<Job>(64);
        let updates = Arc::new(Mutex::new(Publications::default()));
        let out = updates.clone();
        let worker = thread::spawn(move || {
            let mut sig = initial;
            let mut verified = std::time::Instant::now();
            let mut own = None;
            loop {
                match rx.recv_timeout(Duration::from_millis(60)) {
                    Ok(job) => {
                        let mut jobs = vec![job];
                        jobs.extend(rx.try_iter().take(63));
                        let count = jobs.len();
                        match publish(&path, generation, &mut jobs) {
                            Ok((d, invalidated)) => {
                                own = Some(d.version);
                                let mut state = out.lock().unwrap();
                                state.pending.drain(..count);
                                if invalidated || state.refresh || state.update.is_some() {
                                    state.refresh = false;
                                    state.update = Some(Ok(d));
                                }
                            }
                            Err(e) => {
                                crate::diag_log::Store::Learning
                                    .write_failed(crate::diag_log::Cause::Vault);
                                out.lock().unwrap().update = Some(Err(e));
                                break;
                            }
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
                let current = stamp(&path);
                if current != sig
                    || (current.is_some() && verified.elapsed() >= Duration::from_secs(2))
                {
                    let changed = current != sig;
                    verified = std::time::Instant::now();
                    sig = current;
                    let read = Data::read(&path);
                    if read
                        .as_ref()
                        .is_ok_and(|d| !changed || Some(d.version) == own)
                    {
                        continue;
                    }
                    let failed = read.is_err();
                    out.lock().unwrap().update = Some(read);
                    if failed {
                        break;
                    }
                }
            }
        });
        Self {
            tx: Some(tx),
            updates,
            worker: Some(worker),
        }
    }
}
pub struct Learning {
    enabled: bool,
    max_entries: usize,
    data: Data,
    path: Option<PathBuf>,
    writer: Option<Writer>,
    #[cfg(any(target_os = "linux", windows))]
    retiring: Vec<thread::JoinHandle<()>>,
    generation: u64,
    retry: Option<std::time::Instant>,
}
impl Default for Learning {
    fn default() -> Self {
        Self {
            enabled: false,
            max_entries: 1000,
            data: Data::default(),
            path: None,
            writer: None,
            #[cfg(any(target_os = "linux", windows))]
            retiring: Vec::new(),
            generation: 0,
            retry: None,
        }
    }
}
impl Learning {
    #[cfg(any(target_os = "linux", windows))]
    pub(crate) fn writes_drained(&self) -> bool {
        self.retiring.iter().all(thread::JoinHandle::is_finished)
            && self
                .writer
                .as_ref()
                .is_none_or(|writer| writer.updates.lock().is_ok_and(|s| s.pending.is_empty()))
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }
    pub fn len(&self) -> usize {
        self.data.words.len()
    }
    pub fn is_empty(&self) -> bool {
        self.data.words.is_empty()
    }
    pub fn entries_snapshot(&self) -> Vec<(String, String, u32, u64)> {
        self.data
            .words
            .iter()
            .map(|w| {
                (
                    w.reading.clone(),
                    w.surface.clone(),
                    w.count,
                    w.last_used_unix,
                )
            })
            .collect()
    }
    fn record(&self, l: &Link) -> BigramRecord {
        let a = &self.data.words[l.from];
        let b = &self.data.words[l.to];
        BigramRecord {
            prev_surface: a.surface.clone(),
            reading: b.reading.clone(),
            surface: b.surface.clone(),
            count: l.count,
            last_used_unix: b.last_used_unix.min(a.last_used_unix),
        }
    }
    pub fn bigrams_snapshot(&self) -> Vec<BigramRecord> {
        self.data.links.iter().map(|l| self.record(l)).collect()
    }
    pub(crate) fn project(&self, index: &mut kaeru_engine::PersonalIndex) {
        index.replace_history_entries(&self.entries_snapshot(), self.max_entries);
        index.replace_bigram_entries(&self.bigrams_snapshot());
    }
    pub(crate) fn reflect(
        &self,
        index: &mut kaeru_engine::PersonalIndex,
        words: &[Pair],
        prev: Option<&Pair>,
    ) {
        // Rebuild only on a structural change. Ordinary updates set the exact aggregate.
        if self.data.words.len() >= self.max_entries || self.data.links.len() >= MAX_LINKS {
            self.project(index);
            return;
        }
        for (r, s) in words {
            if let Ok(i) = self.data.find(&normalize(r), s) {
                let w = &self.data.words[i];
                index.apply_learned_word(&w.reading, &w.surface, w.count, w.last_used_unix);
                if let Some(from) = prev.and_then(|(r, s)| self.data.find(r, s).ok()) {
                    if let Ok(k) = self
                        .data
                        .links
                        .binary_search_by_key(&(from, i), |l| (l.from, l.to))
                    {
                        index.apply_learned_link(&self.record(&self.data.links[k]));
                    }
                }
            }
        }
    }
    pub fn set_max_entries(&mut self, n: usize) {
        self.max_entries = n.clamp(100, MAX_WORDS);
        self.data.trim(self.max_entries, now_unix())
    }
    pub fn configure_storage(&mut self, path: PathBuf) {
        let active = self.enabled;
        self.set_enabled(false);
        self.path = Some(path);
        if active {
            self.set_enabled(true)
        }
    }
    pub(crate) fn bind_settings(&mut self, generation: u64) {
        if generation != self.generation {
            self.set_enabled(false);
            self.generation = generation;
        }
    }
    pub fn set_enabled(&mut self, on: bool) {
        self.retry = None;
        if on == self.enabled {
            return;
        }
        self.enabled = on;
        if !on {
            self.data = Data::default();
            if let Some(mut writer) = self.writer.take() {
                // Closing the channel is enough. Never join a key-service call on input.
                #[cfg(any(target_os = "linux", windows))]
                {
                    self.retiring.retain(|t| !t.is_finished());
                    self.retiring.extend(writer.worker.take());
                }
                #[cfg(not(any(target_os = "linux", windows)))]
                writer.worker.take();
            }
            return;
        }
        if let Some(path) = &self.path {
            let sig = stamp(path);
            // Do not initialize over a pending migration, even after a user cancels the prompt.
            if sig.is_none()
                && path
                    .parent()
                    .and_then(Path::parent)
                    .is_some_and(|p| p.join("history.json").try_exists().unwrap_or(true))
            {
                self.enabled = false;
                self.retry = Some(std::time::Instant::now());
                return;
            }
            match Data::read(path) {
                Ok(mut d) => {
                    d.trim(self.max_entries, now_unix());
                    self.data = d;
                    self.writer = Some(Writer::start(path.clone(), self.generation, sig));
                }
                Err(_) => {
                    self.enabled = false;
                    self.retry = Some(std::time::Instant::now());
                }
            }
        }
    }
    /// A blocked writer must not leave a revoked, optimistic word available for lookup.
    pub(crate) fn suppress_revoked(&mut self) -> bool {
        let Some(w) = &self.writer else { return false };
        let mut state = w.updates.lock().unwrap();
        if state
            .pending
            .iter()
            .any(|r| r.load(std::sync::atomic::Ordering::Acquire))
        {
            state.refresh = true;
        } else if state.update.is_none() {
            return false;
        }
        drop(state);
        self.data.words.clear();
        self.data.links.clear();
        true
    }
    pub fn reload_if_changed(&mut self) -> bool {
        if self
            .retry
            .is_some_and(|t| t.elapsed() >= Duration::from_secs(2))
        {
            self.set_enabled(true);
            // Reopening an empty store changes no candidates or pending delivery.
            return self.enabled && !self.is_empty();
        }
        let update = self.writer.as_ref().and_then(|w| {
            let mut state = w.updates.lock().unwrap();
            let update = state.update.take()?;
            // Pending optimistic changes are lost when we replace the projection.
            state.refresh = !state.pending.is_empty();
            Some(update)
        });
        match update {
            None => false,
            Some(Ok(mut d)) => {
                d.trim(self.max_entries, now_unix());
                self.data = d;
                true
            }
            Some(Err(_)) => {
                self.set_enabled(false);
                self.retry = Some(std::time::Instant::now());
                true
            }
        }
    }
    fn update(&mut self, change: Change, revoked: Revocation) -> bool {
        if !self.enabled {
            return false;
        }
        let epoch = self.data.epoch;
        if self.data.apply(&change).is_err() {
            return false;
        }
        if let Some(w) = &self.writer {
            let mut state = w.updates.lock().unwrap();
            state.pending.push_back(revoked.clone());
            if w.tx
                .as_ref()
                .unwrap()
                .try_send(Job {
                    epoch,
                    change,
                    revoked,
                })
                .is_err()
            {
                drop(state);
                self.set_enabled(false);
                self.retry = Some(std::time::Instant::now());
                crate::diag_log::Store::Learning.write_failed(crate::diag_log::Cause::Vault);
                return false;
            }
        }
        true
    }
    pub fn delete_entry(&mut self, r: &str, s: &str) -> bool {
        self.update(
            Change::Delete(normalize(r), s.trim().to_owned()),
            Default::default(),
        )
    }
    pub(crate) fn learn(
        &mut self,
        mut words: Vec<Pair>,
        prev: Option<Pair>,
        revoked: Revocation,
    ) -> bool {
        for (r, _) in &mut words {
            *r = normalize(r)
        }
        if words.is_empty() || words.iter().any(|(r, s)| !valid_word(r, s)) {
            return false;
        }
        self.update(
            Change::Learn {
                words,
                prev,
                now: now_unix(),
                limit: self.max_entries,
            },
            revoked,
        )
    }
    pub fn apply(&self, r: &Request, items: &mut [Candidate]) {
        if !self.enabled || r.private || r.kind != InputKind::Normal {
            return;
        }
        let reading = normalize(&r.reading);
        let now = now_unix();
        let score = |item: &Candidate| {
            self.data
                .find(&reading, item.text.trim())
                .ok()
                .map(|i| {
                    let w = &self.data.words[i];
                    frecency_score(w.count, w.last_used_unix, now)
                })
                .unwrap_or_default()
        };
        items.sort_by(|a, b| score(b).total_cmp(&score(a)));
    }
    pub fn zero_query_bigrams(&self, left: &str, limit: usize) -> Vec<String> {
        if !self.enabled || !kaeru_engine::can_trigger_zero_query(left) {
            return vec![];
        }
        let now = now_unix();
        let mut scores = std::collections::HashMap::<String, f32>::new();
        for b in self.bigrams_snapshot() {
            if left.ends_with(&b.prev_surface) {
                let score = b.prev_surface.chars().count() as f32 * 0.25
                    + frecency_score(b.count, b.last_used_unix, now) * 0.55;
                let v = scores.entry(b.surface).or_default();
                *v = v.max(score);
            }
        }
        let mut out: Vec<_> = scores.into_iter().collect();
        out.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        out.into_iter().take(limit).map(|x| x.0).collect()
    }
}

pub(crate) fn is_noun_compound_part(reading: &str, surface: &str) -> bool {
    let r_len = reading.chars().count();
    let s_len = surface.chars().count();
    if !(1..=6).contains(&r_len) || !(1..=6).contains(&s_len) {
        return false;
    }
    let valid_reading = reading.chars().all(|c| {
        ('ぁ'..='ん').contains(&c)
            || ('ァ'..='ヿ').contains(&c)
            || c == 'ー'
            || c.is_ascii_alphanumeric()
    });
    if !valid_reading {
        return false;
    }
    // Restrict compound suggestions strictly to particle-free noun-like segments:
    // pure Kanji / Katakana / ASCII alphanumeric (no hiragana particles or verb okurigana,
    // no punctuation or spaces), with at least one Kanji or Katakana character.
    let mut has_kanji_or_kata = false;
    for c in surface.chars() {
        let is_kanji = ('一'..='鿿').contains(&c) || matches!(c, '々' | 'ヶ' | 'ヵ');
        let is_kata = ('ァ'..='ヿ').contains(&c) || c == 'ー';
        if is_kanji || is_kata {
            has_kanji_or_kata = true;
        } else if !c.is_ascii_alphanumeric() {
            return false;
        }
    }
    has_kanji_or_kata
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn compound_suggestion_only_allows_particle_free_nouns() {
        assert!(is_noun_compound_part("くろ", "黒"));
        assert!(is_noun_compound_part("ねこ", "猫"));
        assert!(is_noun_compound_part("さーばー", "サーバー"));
        assert!(is_noun_compound_part("かんり", "管理"));
        assert!(is_noun_compound_part("えーあい", "AI変換"));

        // Reject particles, verb/adj okurigana, and punctuation
        assert!(!is_noun_compound_part("ねこが", "猫が"));
        assert!(!is_noun_compound_part("あめを", "飴を"));
        assert!(!is_noun_compound_part("の", "の"));
        assert!(!is_noun_compound_part("たべる", "食べる"));
        assert!(!is_noun_compound_part("はしった", "走った"));
        assert!(!is_noun_compound_part("きょう、", "今日、"));
    }
    fn pair(r: &str, s: &str) -> Pair {
        (r.into(), s.into())
    }
    fn job(r: &str, s: &str) -> Job {
        Job {
            epoch: 0,
            revoked: Default::default(),
            change: Change::Learn {
                words: vec![pair(r, s)],
                prev: None,
                now: now_unix(),
                limit: 100,
            },
        }
    }

    #[test]
    fn queued_updates_obey_field_revocation_and_durable_reset() {
        let dir = tempfile::tempdir().unwrap();
        let config = dir.path().join("config.json");
        let path = learning_path_for(&config);
        let a = job("きしゃ", "記者");
        let b = job("えき", "駅");
        a.revoked.store(true, std::sync::atomic::Ordering::Release);
        let (d, reload) = publish(&path, 0, &mut vec![a, b]).unwrap();
        assert!(reload);
        assert_eq!(d.words.len(), 1);
        assert_eq!(d.words[0].surface, "駅");
        assert_eq!(d.words[0].count, 1);
        let stale = job("はし", "箸");
        reset_learning(&config, d.version).unwrap();
        let (after, invalidated) = publish(&path, 0, &mut vec![stale]).unwrap();
        assert!(invalidated);
        assert!(after.words.is_empty());
        assert!(reset_learning(&config, d.version).is_err());
        assert!(load_learning(&config).unwrap().words.is_empty());
    }

    #[test]
    fn revoked_projection_recovers_only_published_words() {
        let dir = tempfile::tempdir().unwrap();
        let path = learning_path_for(&dir.path().join("config.json"));
        publish(&path, 0, &mut vec![job("えき", "駅")]).unwrap();
        let mut learning = Learning::default();
        learning.configure_storage(path.clone());
        learning.set_enabled(true);
        let token = Revocation::default();
        vault::with_snapshot(&path.with_file_name("settings"), |_, _| {
            assert!(learning.learn(vec![pair("はし", "箸")], None, token.clone()));
            assert_eq!(learning.len(), 2);
            token.store(true, std::sync::atomic::Ordering::Release);
            assert!(learning.suppress_revoked());
            assert!(learning.is_empty());
            Ok(())
        })
        .unwrap();
        let start = std::time::Instant::now();
        while !learning.reload_if_changed() {
            assert!(
                start.elapsed() < Duration::from_secs(2),
                "writer failed to restore the authenticated learning view after revocation"
            );
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(learning.len(), 1);
        assert_eq!(learning.entries_snapshot()[0].1, "駅");
    }

    #[test]
    fn confirmed_words_round_trip_encrypted_and_delete_in_both_directions() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config.json");
        let path = learning_path_for(&cfg);
        let mut learning = Learning::default();
        learning.configure_storage(path.clone());
        learning.set_enabled(true);
        let a = pair("カエル", "蛙");
        let b = pair("えき", "駅");
        let c = pair("きしゃ", "汽車");
        assert!(learning.learn(vec![a.clone()], None, Default::default()));
        assert!(learning.learn(
            vec![b.clone()],
            Some(pair("かえる", "蛙")),
            Default::default()
        ));
        assert!(learning.learn(vec![c], Some(b), Default::default()));
        drop(learning);
        let bytes = fs::read(&path).unwrap();
        assert!(bytes.starts_with(b"KIME"));
        for word in ["かえる", "蛙", "駅", "汽車"] {
            assert!(!bytes.windows(word.len()).any(|b| b == word.as_bytes()));
        }
        assert!(!cfg.with_file_name("history.json").exists());
        assert!(!cfg.with_file_name("suggestions.json").exists());
        let v = load_learning(&cfg).unwrap();
        assert_eq!(v.words.len(), 3);
        assert_eq!(v.words.iter().map(|w| w.next.len()).sum::<usize>(), 2);
        let mut config = UserConfig {
            suggest_compounds: true,
            ..Default::default()
        };
        assert_eq!(suggestions(&cfg, &config).unwrap().len(), 2);
        config.private_enabled = true;
        assert!(suggestions(&cfg, &config).unwrap().is_empty());
        config.private_enabled = false;
        dismiss_suggestion(&cfg, "かえるえき", "蛙駅").unwrap();
        assert_eq!(suggestions(&cfg, &config).unwrap().len(), 1);
        let fresh = load_learning(&cfg).unwrap();
        assert!(delete_word(&cfg, v.version, "エキ", "駅").is_err());
        delete_word(&cfg, fresh.version, "エキ", "駅").unwrap();
        let after = load_learning(&cfg).unwrap();
        assert_eq!(after.words.len(), 2);
        assert!(after.words.iter().all(|w| w.next.is_empty()));
        assert!(suggestions(&cfg, &config).unwrap().is_empty());
    }

    #[test]
    fn import_is_explicit_and_does_not_copy_phrases_or_replay_after_reset() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config.json");
        let src = cfg.with_file_name("history.json");
        let legacy = r#"{"version":2,"entries":[{"reading":"はし","surface":"橋","count":2},{"reading":"ハシ","surface":"橋","count":3},{"reading":"あめがふる","surface":"雨が降る","count":4},{"reading":"ひみつ","surface":"P@ss#12","count":2}]}"#;
        fs::write(&src, legacy).unwrap();
        let (kept, excluded, links, hash) = preview_import(&cfg).unwrap().unwrap();
        assert_eq!((kept, excluded, links), (1, 2, 0));
        fs::write(&src, legacy.replace("橋", "箸")).unwrap();
        assert!(import_legacy(&cfg, &hash).is_err());
        fs::write(&src, legacy).unwrap();
        assert!(!learning_path_for(&cfg).exists());
        let mut running = Learning::default();
        running.configure_storage(learning_path_for(&cfg));
        running.set_enabled(true);
        assert!(!running.enabled());
        import_legacy(&cfg, &hash).unwrap();
        running.retry = Some(std::time::Instant::now() - Duration::from_secs(3));
        assert!(running.reload_if_changed());
        assert_eq!(running.len(), 1);
        let v = load_learning(&cfg).unwrap();
        assert_eq!(v.words[0].count, 5);
        reset_learning(&cfg, v.version).unwrap();
        assert!(import_legacy(&cfg, &hash).is_err());
        assert_eq!(fs::read_to_string(src).unwrap(), legacy);
    }

    #[test]
    fn manual_private_revokes_even_jobs_that_outlive_a_quick_toggle() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path().join("config.json");
        let path = learning_path_for(&cfg);
        let normal = UserConfig::default().sanitized();
        let private = UserConfig {
            private_enabled: true,
            ..normal.clone()
        };
        crate::config::update_config(&cfg, &normal, &private).unwrap();
        assert!(publish(&path, 0, &mut vec![]).is_err());
        assert!(publish(&path, 1, &mut vec![]).is_err());
        crate::config::update_config(&cfg, &private, &normal).unwrap();
        assert!(publish(&path, 0, &mut vec![]).is_err());
        assert!(publish(&path, 2, &mut vec![]).is_ok());
        assert!(!path.exists());
    }

    #[test]
    fn malformed_and_dangling_links_are_rejected() {
        let mut d = Data::default();
        d.insert(pair("はし", "箸"), 1, 4);
        d.links.push(Link {
            from: 0,
            to: 1,
            count: 1,
            dismissed: false,
        });
        assert!(Data::decode(Some(&serde_json::to_vec(&d).unwrap())).is_err());
        assert!(Data::decode(Some(b"{}")).is_err());
    }

    #[test]
    fn protected_input_and_secrets_are_never_learned() {
        let mut r = Request {
            reading: "かな".into(),
            context: String::new(),
            kind: InputKind::Normal,
            private: false,
        };
        for value in [
            "P@ssw0rd!",
            "1234",
            "user@example.com",
            "sk-test1234567890",
            "https://example.com",
            "MyPass2026",
            "パスワード#99",
            "a1b2c3d4e5f6a7b8",
        ] {
            assert!(is_excluded_from_learning(&r, value));
        }
        r.private = true;
        assert!(is_excluded_from_learning(&r, "仮名"));
        r.private = false;
        for kind in [InputKind::Pin, InputKind::Password, InputKind::Sensitive] {
            r.kind = kind;
            assert!(is_excluded_from_learning(&r, "仮名"));
        }
    }
}
