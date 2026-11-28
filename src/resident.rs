//! Resident native workers. Typed inputs only enter inherited pipe frames.
use crate::ipc::{
    LocalProcess, CANCEL, MAX_MODEL_FRAME, MAX_MOZC_FRAME, REQUEST, REQUEST_WITH_CONTEXT,
    VERIFY_READING,
};
use crate::model::{match_zenz_output, zenz_prompt, CancellationToken, Reranker};
use crate::native::NativeConversion;
use crate::{validate_request, Candidate, CandidateMetadata, EditKind, InputKind, Request};
use serde::Serialize;
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct PrivateProfile {
    path: PathBuf,
}
impl PrivateProfile {
    fn new(root: &Path) -> Result<Self, String> {
        std::fs::create_dir_all(root).map_err(|_| "could not create isolated profile root")?;
        let mut random = [0u8; 16];
        std::fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut random))
            .map_err(|_| "private profile randomness unavailable")?;
        let suffix: String = random.iter().map(|b| format!("{b:02x}")).collect();
        let path = root.join(format!("ime-{suffix}"));
        #[allow(unused_mut)]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder
            .create(&path)
            .map_err(|_| "could not create private session profile")?;
        Ok(Self { path })
    }
}
impl Drop for PrivateProfile {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

pub struct MozcWorker {
    process: Option<LocalProcess>,
    profile: PrivateProfile,
    executable: PathBuf,
    data: PathBuf,
    pub requests_sent: u64,
    pub restarts: u64,
    pub startup_us: u64,
}
impl MozcWorker {
    pub fn new(executable: &Path, data: &Path, profile_root: &Path) -> Result<Self, String> {
        if !data.is_file() {
            return Err("Mozc dictionary data missing".into());
        }
        let profile = PrivateProfile::new(profile_root)?;
        let mut worker = Self {
            process: None,
            profile,
            executable: executable.to_path_buf(),
            data: data.to_path_buf(),
            requests_sent: 0,
            restarts: 0,
            startup_us: 0,
        };
        worker.start(Duration::from_secs(5))?;
        Ok(worker)
    }
    fn start(&mut self, timeout: Duration) -> Result<(), String> {
        let args = vec![
            OsString::from("--stdio"),
            self.data.as_os_str().to_owned(),
            self.profile.path.as_os_str().to_owned(),
        ];
        let now = Instant::now();
        self.process = Some(LocalProcess::spawn(
            &self.executable,
            &args,
            MAX_MOZC_FRAME,
            timeout,
        )?);
        self.startup_us = now.elapsed().as_micros() as u64;
        Ok(())
    }
    pub fn pid(&self) -> Option<u32> {
        self.process.as_ref().map(LocalProcess::pid)
    }
    pub fn convert(
        &mut self,
        id: u64,
        request: &Request,
        limit: u32,
        budget: Duration,
    ) -> Result<NativeConversion, String> {
        // Gate before any native frame is constructed or written.
        validate_request(request).map_err(str::to_owned)?;
        if request.kind != InputKind::Normal {
            return Err("sensitive input excluded before native conversion".into());
        }
        if id == 0 || !(1..=64).contains(&limit) || request.reading.is_empty() {
            return Err("invalid native request parameters".into());
        }
        if request.reading.len() > 512 || request.reading.chars().any(char::is_control) {
            return Err("invalid native reading".into());
        }
        let now = Instant::now();
        if self.process.is_none() {
            self.start(budget)?;
            self.restarts += 1;
        }
        let context: String = request
            .context
            .split(" ||| ")
            .next()
            .unwrap_or("")
            .chars()
            .rev()
            .take(30)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let use_context =
            !request.private && !context.is_empty() && !context.chars().any(char::is_control);
        let (kind, payload) = if use_context {
            let reading_bytes = request.reading.as_bytes();
            let mut p = limit.to_le_bytes().to_vec();
            p.extend_from_slice(&(u32::from(request.private)).to_le_bytes());
            p.extend_from_slice(&(reading_bytes.len() as u32).to_le_bytes());
            p.extend_from_slice(reading_bytes);
            p.extend_from_slice(context.as_bytes());
            (REQUEST_WITH_CONTEXT, p)
        } else {
            let mut p = limit.to_le_bytes().to_vec();
            p.extend_from_slice(&(u32::from(request.private)).to_le_bytes());
            p.extend_from_slice(request.reading.as_bytes());
            (REQUEST, p)
        };
        let result = (|| {
            let process = self.process.as_mut().unwrap();
            process.send(kind, id, payload, budget.saturating_sub(now.elapsed()))?;
            self.requests_sent += 1;
            let remaining = budget.saturating_sub(now.elapsed());
            let response = process
                .receive(remaining)?
                .ok_or("native conversion deadline exceeded")?;
            if response.request_id != id {
                return Err("native response ID mismatch".into());
            }
            if response.status != 0 {
                return Err(format!(
                    "native conversion failed (status {})",
                    response.status
                ));
            }
            let conversion = NativeConversion::from_bytes(response.text.as_bytes())?;
            if conversion.reading != request.reading {
                return Err("native response reading mismatch".into());
            }
            Ok(conversion)
        })();
        if result.is_err() {
            self.process.take();
        }
        result
    }
    pub fn predict(
        &mut self,
        id: u64,
        request: &Request,
        limit: u32,
        budget: Duration,
    ) -> Result<crate::native::NativePrediction, String> {
        validate_request(request).map_err(str::to_owned)?;
        if request.kind != InputKind::Normal {
            return Err("sensitive input excluded before native prediction".into());
        }
        if id == 0 || !(1..=64).contains(&limit) || request.reading.is_empty() {
            return Err("invalid native prediction parameters".into());
        }
        if request.reading.len() > 512 || request.reading.chars().any(char::is_control) {
            return Err("invalid native reading".into());
        }
        let now = Instant::now();
        if self.process.is_none() {
            self.start(budget)?;
            self.restarts += 1;
        }
        let context: String = request
            .context
            .split(" ||| ")
            .next()
            .unwrap_or("")
            .chars()
            .rev()
            .take(30)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let use_context =
            !request.private && !context.is_empty() && !context.chars().any(char::is_control);
        let reading_bytes = request.reading.as_bytes();
        let mut payload = limit.to_le_bytes().to_vec();
        payload.extend_from_slice(&(u32::from(request.private)).to_le_bytes());
        payload.extend_from_slice(&(reading_bytes.len() as u32).to_le_bytes());
        payload.extend_from_slice(reading_bytes);
        if use_context {
            payload.extend_from_slice(context.as_bytes());
        }
        let result = (|| {
            let process = self.process.as_mut().unwrap();
            process.send(
                crate::ipc::PREDICT,
                id,
                payload,
                budget.saturating_sub(now.elapsed()),
            )?;
            self.requests_sent += 1;
            let remaining = budget.saturating_sub(now.elapsed());
            let response = process
                .receive(remaining)?
                .ok_or("native prediction deadline exceeded")?;
            if response.request_id != id {
                return Err("native prediction response ID mismatch".into());
            }
            if response.status != 0 {
                return Err(format!(
                    "native prediction failed (status {})",
                    response.status
                ));
            }
            crate::native::NativePrediction::from_bytes(response.text.as_bytes())
        })();
        if result.is_err() {
            self.process.take();
        }
        result
    }
    pub fn lattice_paths(
        &mut self,
        id: u64,
        request: &Request,
        limit: u32,
        budget: Duration,
    ) -> Result<crate::native::LatticeSnapshot, String> {
        crate::model::validate_model_scope(request)?;
        if id == 0
            || request.reading.is_empty()
            || request.reading.len() > 512
            || ![32, 64, 128].contains(&limit)
            || request.reading.chars().any(char::is_control)
        {
            return Err("invalid lattice request".into());
        }
        let started = Instant::now();
        if self.process.is_none() {
            self.start(budget)?;
            self.restarts += 1;
        }
        let context = request.context.split(" ||| ").next().unwrap_or("");
        if context.chars().any(char::is_control) {
            return Err("invalid lattice context".into());
        }
        let mut payload = limit.to_le_bytes().to_vec();
        payload.extend_from_slice(&0u32.to_le_bytes());
        payload.extend_from_slice(&(request.reading.len() as u32).to_le_bytes());
        payload.extend_from_slice(request.reading.as_bytes());
        payload.extend_from_slice(context.as_bytes());
        let result = (|| {
            let process = self.process.as_mut().unwrap();
            process.send(
                crate::ipc::LATTICE_PATHS,
                id,
                payload,
                budget.saturating_sub(started.elapsed()),
            )?;
            self.requests_sent += 1;
            let reply = process
                .receive(budget.saturating_sub(started.elapsed()))?
                .ok_or("lattice extraction deadline exceeded")?;
            if reply.request_id != id || reply.status != 0 {
                return Err("invalid lattice response".into());
            }
            let snapshot = crate::native::LatticeSnapshot::from_bytes(reply.text.as_bytes())?;
            if snapshot.reading != request.reading || snapshot.candidates.len() > limit as usize {
                return Err("lattice response request mismatch".into());
            }
            Ok(snapshot)
        })();
        if result.is_err() {
            self.process.take();
        }
        result
    }
    pub fn verify_reading(
        &mut self,
        id: u64,
        request: &Request,
        surface: &str,
        budget: Duration,
        cancellation: &CancellationToken,
    ) -> Result<bool, String> {
        crate::model::validate_model_scope(request)?;
        if id == 0
            || request.reading.is_empty()
            || request.reading.chars().any(char::is_control)
            || surface.is_empty()
            || surface.chars().count() > 128
            || surface.chars().any(char::is_control)
        {
            return Err("invalid reading verification request".into());
        }
        if cancellation.is_cancelled() {
            return Err("superseded request".into());
        }
        let started = Instant::now();
        if self.process.is_none() {
            self.start(budget)?;
            self.restarts += 1;
        }
        let mut payload = 1u32.to_le_bytes().to_vec();
        payload.extend_from_slice(&0u32.to_le_bytes());
        payload.extend_from_slice(&(request.reading.len() as u32).to_le_bytes());
        payload.extend_from_slice(request.reading.as_bytes());
        payload.extend_from_slice(surface.as_bytes());
        let result = (|| {
            let process = self.process.as_mut().unwrap();
            process.send(
                VERIFY_READING,
                id,
                payload,
                budget.saturating_sub(started.elapsed()),
            )?;
            self.requests_sent += 1;
            loop {
                if cancellation.is_cancelled() || started.elapsed() >= budget {
                    return Err("reading verification cancelled or expired".into());
                }
                let Some(reply) = process.receive(
                    budget
                        .saturating_sub(started.elapsed())
                        .min(Duration::from_millis(2)),
                )?
                else {
                    continue;
                };
                if reply.request_id != id || reply.status != 0 {
                    return Err("invalid reading verification response".into());
                }
                return match reply.text.as_str() {
                    "reading_verified" => Ok(true),
                    "reading_mismatch" => Ok(false),
                    _ => Err("invalid reading verification result".into()),
                };
            }
        })();
        if result.is_err() {
            self.process.take();
        }
        result
    }
}
impl Drop for MozcWorker {
    fn drop(&mut self) {
        self.process.take();
    }
}

#[derive(Default)]
pub struct ModelStats {
    pub pid: AtomicU32,
    pub requests: AtomicU64,
    pub completed: AtomicU64,
    pub cancelled: AtomicU64,
    pub timed_out: AtomicU64,
    pub restarted: AtomicU64,
    pub startup_us: AtomicU64,
    pub last_inference_us: AtomicU64,
}
#[derive(Serialize)]
pub struct ModelStatsView {
    pub pid: u32,
    pub requests: u64,
    pub completed: u64,
    pub cancelled: u64,
    pub timed_out: u64,
    pub restarted: u64,
    pub startup_us: u64,
    pub last_inference_us: u64,
}
impl ModelStats {
    pub fn snapshot(&self) -> ModelStatsView {
        ModelStatsView {
            pid: self.pid.load(Ordering::Acquire),
            requests: self.requests.load(Ordering::Acquire),
            completed: self.completed.load(Ordering::Acquire),
            cancelled: self.cancelled.load(Ordering::Acquire),
            timed_out: self.timed_out.load(Ordering::Acquire),
            restarted: self.restarted.load(Ordering::Acquire),
            startup_us: self.startup_us.load(Ordering::Acquire),
            last_inference_us: self.last_inference_us.load(Ordering::Acquire),
        }
    }
}

pub struct ResidentZenz {
    process: Option<LocalProcess>,
    executable: PathBuf,
    model: PathBuf,
    compat: bool,
    next_id: u64,
    pub stats: Arc<ModelStats>,
}

pub fn verify_zenz_draft(
    verifier: &mut MozcWorker,
    request: &Request,
    text: &str,
    candidates: &[Candidate],
    metadata: &[CandidateMetadata],
    budget: Duration,
    cancellation: &CancellationToken,
) -> Result<bool, String> {
    crate::model::validate_model_scope(request)?;
    if cancellation.is_cancelled() {
        return Err("superseded request".into());
    }
    let reading = crate::dictionary::normalize(&request.reading);
    if text.is_empty() || text.chars().count() > 128 || text.chars().any(char::is_control) {
        return Ok(false);
    }
    if crate::dictionary::normalize(text) == reading
        && !crate::model::is_functional_hiragana_word(&reading)
    {
        return Ok(false);
    }
    // Exact native candidates already have a checked reading; corrected readings do not.
    if candidates.iter().enumerate().any(|(i, c)| {
        c.text == text
            && metadata.get(i).is_some_and(|m| {
                m.edit_kind == EditKind::Exact
                    && m.mozc_cost.is_some()
                    && crate::dictionary::normalize(&m.candidate_reading) == reading
            })
    }) {
        return Ok(true);
    }
    verifier.verify_reading(
        verifier
            .requests_sent
            .checked_add(1)
            .ok_or("verification ID exhausted")?,
        request,
        text,
        budget,
        cancellation,
    )
}

pub struct VerifiedZenzReranker {
    pub draft: ResidentZenz,
    pub verifier: MozcWorker,
}
impl Reranker for VerifiedZenzReranker {
    fn name(&self) -> &'static str {
        "resident_zenz_verified"
    }
    fn rank(
        &mut self,
        request: &Request,
        candidates: &[Candidate],
        budget: Duration,
    ) -> Result<Vec<usize>, String> {
        self.rerank_with_metadata(
            request,
            candidates,
            &[],
            budget,
            &CancellationToken::never(),
        )?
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
        crate::model::validate_model_scope(request)?;
        let started = Instant::now();
        let text = self
            .draft
            .generate(request, budget.mul_f32(0.8), cancellation)?;
        let accepted = verify_zenz_draft(
            &mut self.verifier,
            request,
            &text,
            candidates,
            metadata,
            budget.saturating_sub(started.elapsed()),
            cancellation,
        )?;
        if cancellation.is_cancelled() || started.elapsed() >= budget {
            return Err("verified draft cancelled or expired".into());
        }
        if !accepted {
            let base = metadata
                .iter()
                .position(|m| m.edit_kind == EditKind::Exact)
                .unwrap_or(0);
            return Ok(candidates
                .get(base)
                .into_iter()
                .chain(
                    candidates
                        .iter()
                        .enumerate()
                        .filter_map(|(i, c)| (i != base).then_some(c)),
                )
                .cloned()
                .collect());
        }
        let chosen = candidates
            .iter()
            .find(|c| c.text == text)
            .cloned()
            .unwrap_or(Candidate {
                text: text.clone(),
                source: "zenz_verified_draft".into(),
            });
        Ok(std::iter::once(chosen)
            .chain(candidates.iter().filter(|c| c.text != text).cloned())
            .take(64)
            .collect())
    }
}
impl ResidentZenz {
    pub fn new(executable: &Path, model: &Path, compat: bool) -> Result<Self, String> {
        if !model.is_file() {
            return Err("local zenz model missing".into());
        }
        let mut worker = Self {
            process: None,
            executable: executable.to_path_buf(),
            model: model.to_path_buf(),
            compat,
            next_id: 0,
            stats: Arc::new(ModelStats::default()),
        };
        worker.start(Duration::from_secs(5))?;
        Ok(worker)
    }
    fn start(&mut self, timeout: Duration) -> Result<(), String> {
        let mut args = vec![self.model.as_os_str().to_owned()];
        if self.compat {
            args.push(OsString::from("--experimental-gpt2-override"));
        }
        let start = Instant::now();
        let process = LocalProcess::spawn(&self.executable, &args, MAX_MODEL_FRAME, timeout)?;
        self.stats.pid.store(process.pid(), Ordering::Release);
        self.stats
            .startup_us
            .store(start.elapsed().as_micros() as u64, Ordering::Release);
        self.process = Some(process);
        Ok(())
    }
    fn reset(&mut self) {
        self.process.take();
        self.stats.pid.store(0, Ordering::Release);
    }
    fn cancel_and_drain(&mut self, id: u64) {
        let Some(process) = self.process.as_mut() else {
            return;
        };
        let cancelled = process
            .send(CANCEL, id, Vec::new(), Duration::from_millis(5))
            .is_ok();
        let received = if cancelled {
            process
                .receive(Duration::from_millis(100))
                .ok()
                .flatten()
                .is_some_and(|r| r.request_id == id)
        } else {
            false
        };
        if !received {
            self.reset();
        }
    }
    fn rank_inner(
        &mut self,
        r: &Request,
        c: &[Candidate],
        budget: Duration,
        cancellation: &CancellationToken,
    ) -> Result<Vec<usize>, String> {
        let text = self.generate_prompt(r, zenz_prompt(r), budget, cancellation)?;
        match_zenz_output(&text, c, &r.reading)
    }
    pub fn generate(
        &mut self,
        r: &Request,
        budget: Duration,
        cancellation: &CancellationToken,
    ) -> Result<String, String> {
        self.generate_prompt(r, crate::model::zenz_draft_prompt(r), budget, cancellation)
    }
    fn generate_prompt(
        &mut self,
        r: &Request,
        prompt: String,
        budget: Duration,
        cancellation: &CancellationToken,
    ) -> Result<String, String> {
        // Defense in depth: public direct calls must obey Engine's privacy gate.
        crate::model::validate_model_scope(r)?;
        if cancellation.is_cancelled() {
            return Err("superseded request".into());
        }
        let start = Instant::now();
        if self.process.is_none() {
            self.start(budget)?;
            self.stats.restarted.fetch_add(1, Ordering::AcqRel);
        }
        if cancellation.is_cancelled() {
            return Err("superseded request".into());
        }
        if start.elapsed() >= budget {
            return Err("model warmup exceeded request deadline".into());
        }
        self.next_id = self
            .next_id
            .checked_add(1)
            .ok_or("worker request ID exhausted")?;
        let id = self.next_id;
        let remaining = budget.saturating_sub(start.elapsed());
        let ms = remaining.as_millis().clamp(1, 60_000) as u32;
        let mut payload = ms.to_le_bytes().to_vec();
        payload.extend_from_slice(&128u32.to_le_bytes());
        payload.extend_from_slice(prompt.as_bytes());
        if self
            .process
            .as_mut()
            .unwrap()
            .send(REQUEST, id, payload, remaining)
            .is_err()
        {
            self.reset();
            return Err("model IPC request failed".into());
        }
        self.stats.requests.fetch_add(1, Ordering::AcqRel);
        loop {
            if cancellation.is_cancelled() {
                self.stats.cancelled.fetch_add(1, Ordering::AcqRel);
                self.cancel_and_drain(id);
                return Err("superseded request".into());
            }
            if start.elapsed() >= budget {
                self.stats.timed_out.fetch_add(1, Ordering::AcqRel);
                self.cancel_and_drain(id);
                return Err("model deadline exceeded".into());
            }
            let remaining = budget
                .saturating_sub(start.elapsed())
                .min(Duration::from_millis(2));
            let response = match self.process.as_mut().unwrap().receive(remaining) {
                Ok(Some(r)) => r,
                Ok(None) => continue,
                Err(_) => {
                    self.reset();
                    return Err("model IPC response failed".into());
                }
            };
            if response.request_id != id {
                self.reset();
                return Err("model response ID mismatch".into());
            }
            self.stats
                .last_inference_us
                .store(response.elapsed_us, Ordering::Release);
            if cancellation.is_cancelled() {
                self.stats.cancelled.fetch_add(1, Ordering::AcqRel);
                return Err("superseded request".into());
            }
            match response.status {
                0 => {
                    self.stats.completed.fetch_add(1, Ordering::AcqRel);
                    let raw = response.text.trim();
                    let text = raw.strip_suffix("[end of text]").unwrap_or(raw).trim_end();
                    let text = if r.reading.ends_with('。') {
                        text
                    } else {
                        text.strip_suffix('。').unwrap_or(text)
                    };
                    if text.is_empty()
                        || text.chars().count() > 128
                        || text.chars().any(char::is_control)
                    {
                        return Err("invalid generated draft".into());
                    }
                    return Ok(text.to_owned());
                }
                3 => {
                    self.stats.cancelled.fetch_add(1, Ordering::AcqRel);
                    return Err("model request cancelled".into());
                }
                4 => {
                    self.stats.timed_out.fetch_add(1, Ordering::AcqRel);
                    return Err("model deadline exceeded".into());
                }
                _ => {
                    self.reset();
                    return Err("model worker rejected or failed request".into());
                }
            }
        }
    }
}
impl Reranker for ResidentZenz {
    fn name(&self) -> &'static str {
        if self.compat {
            "resident_zenz_cpu_tokenizer_compat_experiment"
        } else {
            "resident_zenz_cpu"
        }
    }
    fn rank(
        &mut self,
        r: &Request,
        c: &[Candidate],
        budget: Duration,
    ) -> Result<Vec<usize>, String> {
        self.rank_inner(r, c, budget, &CancellationToken::never())
    }
    fn rank_cancelable(
        &mut self,
        r: &Request,
        c: &[Candidate],
        budget: Duration,
        cancellation: &CancellationToken,
    ) -> Result<Vec<usize>, String> {
        self.rank_inner(r, c, budget, cancellation)
    }
}
