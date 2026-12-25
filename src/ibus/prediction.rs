//! The Japanese composition submachine. Only step() changes a live prediction.
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use crate::interaction::{Delivery, Prepared};
use kaeru_engine::llama_ffi::GenerationGate;
use kaeru_engine::{apply_kana_transform, to_fullwidth_ascii, KanaTransform, PreeditBuffer};

const AMBIGUOUS_PAUSE: Duration = Duration::from_millis(110);

// Never restart the counter on focus, reset or a return to the same spelling.
pub(super) fn fresh() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Debug)]
pub(super) struct Prefix {
    pub reading: String,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Request {
    Local,
    Rerank,
    Normal,
    Live,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Job {
    id: u64,
    pub kind: Request,
    show_at: Instant,
    generate_at: Instant,
    deadline: Instant,
}

#[derive(Clone, Copy, Debug)]
struct Timer {
    id: u64,
    due: Instant,
}

impl Timer {
    fn new(due: Instant) -> Self {
        Self { id: fresh(), due }
    }
}

#[derive(Clone, Debug, Default)]
pub(super) struct Output {
    words: Vec<String>,
    repairs: Vec<String>,
}

impl From<Vec<String>> for Output {
    fn from(words: Vec<String>) -> Self {
        Self {
            words,
            repairs: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum AsciiCase {
    Lower,
    Upper,
    Initial,
}

#[derive(Clone, Debug, Default)]
enum Choices {
    #[default]
    None,
    Light(Vec<String>, Vec<f32>),
    Popup(Output),
    Live(Output),
    Transform(String, Option<(KanaTransform, AsciiCase)>),
}

impl Choices {
    fn words(&self) -> &[String] {
        match self {
            Self::None => &[],
            Self::Light(items, _) => items,
            Self::Popup(out) | Self::Live(out) => &out.words,
            Self::Transform(word, _) => std::slice::from_ref(word),
        }
    }
}

#[derive(Clone, Debug)]
enum Phase {
    Editing(Choices),
    Waiting(Choices, Timer, Request, Instant),
    Running(Choices, Timer, Job),
    Ready(Choices, Job),
    Selecting(Choices, usize),
    Closed,
}

#[derive(Clone, Debug)]
pub(super) struct Prediction {
    phase: Phase,
    view_id: u64,
    reading: String,
    prefix: Option<Arc<Prefix>>,
}

impl Default for Prediction {
    fn default() -> Self {
        Self {
            phase: Phase::Editing(Choices::None),
            view_id: fresh(),
            reading: String::new(),
            prefix: None,
        }
    }
}

pub(super) enum Event {
    Edit {
        reading: String,
        words: Vec<String>,
        priors: Vec<f32>,
        request: Option<Request>,
        delay_ms: u32,
        append: bool,
        complete: bool,
    },
    Clear,
    Select {
        reverse: bool,
    },
    Transform(KanaTransform, String),
    Release,
    Commit,
    Convert,
    Poll {
        id: u64,
        result: Option<Output>,
        complete: bool,
    },
    TimerFailed(u64),
    Keep,
    End,
}

impl Event {
    pub(super) fn transform(kind: KanaTransform, buf: &PreeditBuffer) -> Self {
        // Apply case to ASCII before expanding the width, even after accepting a full-width edit.
        let source = match kind {
            KanaTransform::FullwidthAscii => KanaTransform::HalfwidthAscii,
            other => other,
        };
        Self::Transform(
            kind,
            apply_kana_transform(source, &buf.clone().finish(), buf.raw_ascii()),
        )
    }
}

impl Prediction {
    fn choices(&self) -> &Choices {
        match &self.phase {
            Phase::Selecting(list, _)
            | Phase::Waiting(list, ..)
            | Phase::Ready(list, _)
            | Phase::Running(list, ..)
            | Phase::Editing(list) => list,
            Phase::Closed => &Choices::None,
        }
    }

    pub fn words(&self) -> &[String] {
        self.choices().words()
    }
    pub fn is_transform(&self) -> bool {
        matches!(self.choices(), Choices::Transform(..))
    }
    pub fn can_learn(&self, text: &str) -> bool {
        match self.choices() {
            Choices::Transform(..) => false,
            Choices::Popup(out) | Choices::Live(out) => !out.repairs.iter().any(|t| t == text),
            Choices::None | Choices::Light(..) => true,
        }
    }

    pub fn priors(&self) -> &[f32] {
        match self.choices() {
            Choices::Light(_, scores) => scores,
            _ => &[],
        }
    }
    pub fn reading(&self) -> &str {
        &self.reading
    }
    pub fn prefix(&self) -> Option<&Prefix> {
        self.prefix.as_deref()
    }
    pub fn selected(&self) -> Option<usize> {
        if let Phase::Selecting(_, idx) = self.phase {
            Some(idx)
        } else {
            None
        }
    }
    pub fn view_id(&self) -> u64 {
        self.view_id
    }
    pub fn popup(&self) -> bool {
        matches!(self.choices(), Choices::Popup(_)) || self.selected().is_some()
    }

    pub fn full_live(&self, reading: &str) -> Option<&str> {
        if self.reading == reading && matches!(self.choices(), Choices::Live(_)) {
            self.words().first().map(String::as_str)
        } else {
            None
        }
    }

    pub fn job(&self) -> Option<Job> {
        if let Phase::Running(_, _, job) | Phase::Ready(_, job) = self.phase {
            Some(job)
        } else {
            None
        }
    }

    pub fn collectable_job(&self, now: Instant) -> Option<Job> {
        match self.phase {
            Phase::Running(_, _, job) if job.show_at <= now && now < job.deadline => Some(job),
            _ => None,
        }
    }

    pub fn conversion_job(&self, now: Instant) -> Option<Job> {
        match self.phase {
            Phase::Ready(_, job) => Some(job),
            Phase::Running(_, _, job) if job.kind != Request::Rerank && now < job.deadline => {
                Some(job)
            }
            _ => None,
        }
    }

    fn timer(&self) -> Option<Timer> {
        match self.phase {
            Phase::Waiting(_, timer, ..) | Phase::Running(_, timer, _) => Some(timer),
            Phase::Editing(_) | Phase::Ready(..) | Phase::Selecting(..) | Phase::Closed => None,
        }
    }

    pub fn poll_id(&self) -> Option<u64> {
        self.timer().map(|t| t.id)
    }
    pub fn delay(&self, now: Instant) -> Option<u32> {
        self.timer().map(|t| {
            t.due
                .saturating_duration_since(now)
                .as_nanos()
                .div_ceil(1_000_000)
                .max(1) as u32
        })
    }

    fn run(choices: Choices, kind: Request, now: Instant, show_at: Instant) -> Phase {
        let deadline = now + Duration::from_millis(1600);
        let lead = show_at
            .saturating_duration_since(now)
            .saturating_sub(Duration::from_millis(120));
        let job = Job {
            generate_at: now + lead.min(Duration::from_millis(64)),
            id: fresh(),
            kind,
            show_at,
            deadline,
        };
        let first = if show_at > now {
            show_at
        } else {
            now + Duration::from_millis(10)
        };
        Phase::Running(choices, Timer::new(first), job)
    }

    fn settle(&mut self, kind: Request, result: Output, complete: bool) -> Phase {
        let result = if result.words.iter().any(|s| s.trim().is_empty()) {
            Output::default()
        } else {
            result
        };
        if kind == Request::Live {
            if let Some(text) = result.words.first() {
                self.prefix = Some(Arc::new(Prefix {
                    reading: self.reading.clone(),
                    text: text.clone(),
                }));
                if complete {
                    return Phase::Editing(Choices::Live(result));
                }
            }
            return Phase::Editing(Choices::None);
        }
        Phase::Editing(Choices::Popup(if result.words.is_empty() {
            self.words().to_vec().into()
        } else {
            result
        }))
    }

    pub fn step(&mut self, event: Event, now: Instant) {
        if matches!(self.phase, Phase::Closed) {
            return;
        }
        let mut keep_view = false;
        self.phase = match event {
            Event::Edit {
                reading,
                words,
                priors,
                request,
                delay_ms,
                append,
                complete,
            } => {
                self.reading = reading;
                self.prefix = self.prefix.take().filter(|p| {
                    append && request == Some(Request::Live) && self.reading.starts_with(&p.reading)
                });
                let choices = Choices::Light(words, priors);
                match request {
                    None => Phase::Editing(choices),
                    Some(Request::Live) => {
                        let pause = now + AMBIGUOUS_PAUSE;
                        if complete {
                            // A final か may start the next word, e.g. あしたのか(いぎ).
                            let previous = self
                                .prefix
                                .as_ref()
                                .map_or(0, |p| p.reading.chars().count());
                            let short = self.reading.chars().count() < previous + 3;
                            let show_at = if self.reading.ends_with('か') {
                                pause
                            } else if short
                                && !self.reading.ends_with([
                                    'は', 'が', 'を', 'に', 'で', 'と', 'の', 'も', 'へ', 'ね',
                                    'よ', '、', '。', '！', '？',
                                ])
                            {
                                now + Duration::from_millis(85)
                            } else {
                                now
                            };
                            Self::run(choices, Request::Live, now, show_at)
                        } else {
                            Phase::Waiting(choices, Timer::new(pause), Request::Live, pause)
                        }
                    }
                    Some(kind) => {
                        let show_at = now + Duration::from_millis(delay_ms.into());
                        let start = match kind {
                            // The next timer turn coalesces a burst of keys before dispatch.
                            Request::Normal if complete => now,
                            Request::Normal => show_at.min(now + AMBIGUOUS_PAUSE),
                            _ => show_at,
                        };
                        Phase::Waiting(choices, Timer::new(start), kind, show_at)
                    }
                }
            }
            Event::Clear => {
                self.prefix = None;
                self.reading.clear();
                Phase::Editing(Choices::None)
            }
            Event::Transform(kind, mut text) => {
                self.prefix = None;
                let case = if matches!(
                    kind,
                    KanaTransform::FullwidthAscii | KanaTransform::HalfwidthAscii
                ) {
                    use AsciiCase::*;
                    let next = match self.choices() {
                        Choices::Transform(_, Some((last, Lower))) if *last == kind => Upper,
                        Choices::Transform(_, Some((last, Upper))) if *last == kind => Initial,
                        _ => Lower,
                    };
                    text.make_ascii_lowercase();
                    match next {
                        Lower => {}
                        Upper => text.make_ascii_uppercase(),
                        Initial => {
                            if let Some(i) = text.find(|ch: char| ch.is_ascii_alphabetic()) {
                                text[i..=i].make_ascii_uppercase();
                            }
                        }
                    }
                    if kind == KanaTransform::FullwidthAscii {
                        text = to_fullwidth_ascii(&text);
                    }
                    Some((kind, next))
                } else {
                    None
                };
                Phase::Selecting(Choices::Transform(text, case), 0)
            }
            Event::Select { reverse } => {
                let n = self.words().len();
                if n == 0 {
                    return;
                }
                let idx = match (self.selected(), reverse) {
                    (None, false) => 0,
                    (None, true) => n - 1,
                    (Some(i), false) => (i + 1) % n,
                    (Some(i), true) => (i + n - 1) % n,
                };
                Phase::Selecting(self.choices().clone(), idx)
            }
            Event::Release => {
                let Phase::Selecting(choices, _) = &self.phase else {
                    return;
                };
                Phase::Editing(match choices {
                    Choices::Transform(text, _) => Choices::Transform(text.clone(), None),
                    _ => choices.clone(),
                })
            }
            Event::Commit | Event::Convert | Event::End => {
                self.reading.clear();
                self.prefix = None;
                Phase::Closed
            }
            Event::Poll {
                id,
                result,
                complete,
            } => {
                if self.poll_id() != Some(id) {
                    return;
                }
                match &self.phase {
                    Phase::Waiting(choices, timer, kind, show_at) => {
                        if now < timer.due {
                            Phase::Waiting(choices.clone(), Timer::new(timer.due), *kind, *show_at)
                        } else if *kind == Request::Local {
                            Phase::Editing(Choices::Popup(choices.words().to_vec().into()))
                        } else {
                            Self::run(choices.clone(), *kind, now, *show_at)
                        }
                    }
                    Phase::Running(choices, _, job) => {
                        if now >= job.deadline {
                            self.settle(job.kind, Output::default(), complete)
                        } else if now < job.show_at {
                            Phase::Running(choices.clone(), Timer::new(job.show_at), *job)
                        } else if let Some(output) = result {
                            let job = *job;
                            let reusable = complete
                                && !output.words.is_empty()
                                && job.kind != Request::Rerank
                                && output.words.iter().all(|w| !w.trim().is_empty());
                            match self.settle(job.kind, output, complete) {
                                Phase::Editing(list) if reusable => Phase::Ready(list, job),
                                phase => phase,
                            }
                        } else {
                            let interval = if job.kind == Request::Live { 5 } else { 15 };
                            let next = (now + Duration::from_millis(interval)).min(job.deadline);
                            let display = match choices {
                                Choices::Light(words, _) if job.kind == Request::Normal && !words.is_empty() => {
                                    Choices::Popup(words.clone().into())
                                }
                                _ => {
                                    keep_view = true;
                                    choices.clone()
                                }
                            };
                            Phase::Running(display, Timer::new(next), *job)
                        }
                    }
                    Phase::Editing(_) | Phase::Ready(..) | Phase::Selecting(..) | Phase::Closed => {
                        return
                    }
                }
            }
            Event::TimerFailed(id) => {
                if self.poll_id() != Some(id) {
                    return;
                }
                let (kind, show_at) = match self.phase {
                    Phase::Waiting(_, _, kind, show_at) => (kind, show_at),
                    Phase::Running(_, _, job) => (job.kind, job.show_at),
                    Phase::Editing(_) | Phase::Ready(..) | Phase::Selecting(..) | Phase::Closed => {
                        return
                    }
                };
                if kind == Request::Normal && now < show_at {
                    Phase::Editing(self.choices().clone())
                } else {
                    self.settle(kind, Output::default(), false)
                }
            }
            Event::Keep => return,
        };
        if !keep_view { self.view_id = fresh(); }
    }
}

// A wakeup is coalesced, never the work itself. Replacing the slot drops obsolete input.
type Task = Box<dyn FnOnce() + Send>;

struct Worker {
    slot: Arc<Mutex<Option<Task>>>,
    wake: mpsc::SyncSender<()>,
    handle: std::thread::JoinHandle<()>,
}

impl Worker {
    fn start(idle: impl Fn() + Send + 'static) -> std::io::Result<Self> {
        let slot = Arc::new(Mutex::new(None::<Task>));
        let (wake, rx) = mpsc::sync_channel(1);
        let work = slot.clone();
        let handle = std::thread::Builder::new()
            .name("kaeru-prediction".into())
            .spawn(move || loop {
                match rx.recv_timeout(Duration::from_secs(60)) {
                    Ok(()) => (),
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        idle();
                        continue;
                    }
                }
                let next = work.lock().unwrap().take();
                if let Some(task) = next {
                    task();
                }
            })?;
        Ok(Self { slot, wake, handle })
    }
}

#[derive(Default)]
pub(super) struct Predictions {
    worker: Option<Worker>,
    active: Option<Active>,
}

struct Active {
    job: Job,
    cancel: Arc<AtomicBool>,
    result: mpsc::Receiver<Output>,
    prepared: mpsc::Receiver<Prepared>,
    demanded: Arc<AtomicBool>,
    promote: Option<mpsc::Sender<()>>,
}

impl Predictions {
    pub fn new(session: &crate::interaction::Session) -> Self {
        Self {
            worker: session
                .idle_task()
                .and_then(|idle| Worker::start(idle).ok()),
            active: None,
        }
    }

    pub fn activity(&self) {
        if let Some(worker) = &self.worker {
            let _ = worker.wake.try_send(());
        }
    }

    pub fn start(
        &mut self,
        job: Job,
        task: impl FnOnce(Instant, Arc<AtomicBool>, Option<GenerationGate>, Delivery<'_>) -> Vec<String>
            + Send
            + 'static,
    ) {
        self.cancel();
        if self.worker.is_none() {
            self.worker = Worker::start(|| {}).ok();
        }
        let Some(worker) = &self.worker else { return };
        let (tx, result) = mpsc::channel();
        let (full, prepared) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let (promote, gate) = if job.generate_at > Instant::now() {
            let (tx, demand) = mpsc::channel();
            (
                Some(tx),
                Some(GenerationGate {
                    until: job.generate_at,
                    demand,
                }),
            )
        } else {
            (None, None)
        };
        let demanded = Arc::new(AtomicBool::new(false));
        self.active = Some(Active {
            demanded: demanded.clone(),
            promote,
            job,
            cancel: cancel.clone(),
            prepared,
            result,
        });
        *worker.slot.lock().unwrap() = Some(Box::new(move || {
            if Instant::now() < job.deadline && !cancel.load(Ordering::Relaxed) {
                let mut repairs = Vec::new();
                let words = task(
                    job.deadline,
                    cancel,
                    gate,
                    Delivery {
                        full,
                        demanded,
                        repairs: &mut repairs,
                    },
                );
                let _ = tx.send(Output { words, repairs });
            }
        }));
        if let Err(mpsc::TrySendError::Disconnected(_)) = worker.wake.try_send(()) {
            self.cancel();
        }
    }

    pub fn cancel(&mut self) {
        if let Some(active) = self.active.take() {
            active.cancel.store(true, Ordering::Relaxed);
            if let Some(worker) = &self.worker {
                worker.slot.lock().unwrap().take();
            }
        }
    }

    // Only explicit conversion may wait. The producer sends before starting completions.
    pub fn take_full(&self, job: Job) -> Option<Prepared> {
        let active = self.active.as_ref().filter(|a| a.job == job)?;
        active.demanded.store(true, Ordering::Release);
        if let Some(promote) = &active.promote {
            let _ = promote.send(());
        }
        active
            .prepared
            .recv_timeout(job.deadline.saturating_duration_since(Instant::now()))
            .ok()
    }

    pub fn result(&self, job: Job) -> Option<Output> {
        let Some(active) = self.active.as_ref().filter(|a| a.job == job) else {
            return Some(Output::default());
        };
        match active.result.try_recv() {
            Ok(items) => Some(items),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(Output::default()),
        }
    }
}

impl Drop for Predictions {
    fn drop(&mut self) {
        self.cancel();
        if let Some(worker) = self.worker.take() {
            drop(worker.wake);
            let _ = worker.handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(reading: &str, request: Option<Request>, complete: bool) -> Event {
        Event::Edit {
            reading: reading.into(),
            priors: Vec::new(),
            words: if request == Some(Request::Live) {
                vec![]
            } else {
                vec!["一".into(), "二".into()]
            },
            request,
            delay_ms: 500,
            append: true,
            complete,
        }
    }

    fn state(p: &Prediction) -> char {
        match p.phase {
            Phase::Editing(_) => 'E',
            Phase::Waiting(..) => 'W',
            Phase::Running(..) => 'R',
            Phase::Ready(..) => 'D',
            Phase::Selecting(..) => 'S',
            Phase::Closed => 'C',
        }
    }

    #[test]
    fn repair_metadata_survives_selection_and_release_but_not_edits() {
        let now = Instant::now();
        let mut p = Prediction::default();
        p.step(edit("ふいんき", Some(Request::Live), true), now);
        p.step(
            Event::Poll {
                id: p.poll_id().unwrap(),
                result: Some(Output {
                    words: vec!["雰囲気".into(), "ふいんき".into()],
                    repairs: vec!["雰囲気".into()],
                }),
                complete: true,
            },
            now,
        );
        assert_eq!(p.full_live("ふいんき"), Some("雰囲気"));
        for event in [
            Event::Keep,
            Event::Select { reverse: false },
            Event::Release,
        ] {
            p.step(event, now);
            assert!(!p.can_learn("雰囲気"));
            assert!(p.can_learn("ふいんき"));
        }
        p.step(edit("ふんいき", None, true), now);
        assert!(p.can_learn("雰囲気"));
        p.step(
            Event::Transform(KanaTransform::Katakana, "フンイキ".into()),
            now,
        );
        assert!(!p.can_learn("フンイキ"));
    }

    #[test]
    fn transition_table_and_effects() {
        let now = Instant::now();
        let mut editing = Prediction::default();
        editing.step(edit("いち", None, true), now);
        let mut waiting = editing.clone();
        waiting.step(edit("いち", Some(Request::Normal), true), now);
        let due = now + Duration::from_millis(500);
        let mut running = waiting.clone();
        running.step(
            Event::Poll {
                id: waiting.poll_id().unwrap(),
                result: None,
                complete: true,
            },
            due,
        );
        let mut ready = running.clone();
        ready.step(
            Event::Poll {
                id: running.poll_id().unwrap(),
                result: Some(vec!["壱".into()].into()),
                complete: true,
            },
            due,
        );
        assert_eq!(state(&ready), 'D');
        let mut selecting = editing.clone();
        selecting.step(Event::Select { reverse: false }, now);
        let mut closed = editing.clone();
        closed.step(Event::End, now);
        for (column, from) in [editing, waiting, running, ready, selecting, closed]
            .iter()
            .enumerate()
        {
            let id = from.poll_id().unwrap_or(0);
            for (row, (event, expected)) in [
                (edit("いち", Some(Request::Normal), true), "WWWWWC"),
                (Event::Clear, "EEEEEC"),
                (Event::Select { reverse: true }, "SSSSSC"),
                (
                    Event::Transform(KanaTransform::Katakana, "イチ".into()),
                    "SSSSSC",
                ),
                (Event::Release, "EWRDEC"),
                (Event::Commit, "CCCCCC"),
                (Event::Convert, "CCCCCC"),
                (
                    Event::Poll {
                        id,
                        result: Some(vec!["壱".into()].into()),
                        complete: true,
                    },
                    "ERDDSC",
                ),
                (Event::TimerFailed(id), "EEEDSC"),
                (Event::Keep, "EWRDSC"),
                (Event::End, "CCCCCC"),
            ]
            .into_iter()
            .enumerate()
            {
                let mut p = from.clone();
                p.step(event, due);
                let want = expected.as_bytes()[column] as char;
                assert_eq!(state(&p), want, "event {row} from {}", state(from));
                assert_eq!(p.poll_id().is_some(), matches!(want, 'W' | 'R'));
                assert_eq!(p.job().is_some(), matches!(want, 'R' | 'D'));
                assert_eq!(p.selected().is_some(), want == 'S');
                if let Some(i) = p.selected() {
                    assert!(i < p.words().len());
                }
                if want == 'C' {
                    assert!(p.words().is_empty() && p.reading().is_empty() && p.prefix().is_none());
                }
                if row == 9 || column == 5 {
                    assert_eq!(p.view_id(), from.view_id());
                    assert_eq!(p.job(), from.job());
                    assert_eq!(p.poll_id(), from.poll_id());
                }
            }
        }
    }

    #[test]
    fn normal_conversion_starts_during_pause_and_preserves_popup_delay() {
        let t = Instant::now();
        let mut p = Prediction::default();
        let poll = |id| Event::Poll {
            id,
            result: Some(vec!["壱".into()].into()),
            complete: true,
        };
        for delay in [60, 150, 500, 1500] {
            let start = 1;
            let mut event = edit("いち", Some(Request::Normal), true);
            if let Event::Edit { delay_ms, .. } = &mut event {
                *delay_ms = delay;
            }
            p.step(event, t);
            assert_eq!(p.delay(t), Some(start));
            let due = t + Duration::from_millis(delay.into());
            p.step(
                poll(p.poll_id().unwrap()),
                t + Duration::from_millis(start.into()),
            );
            let job = p.job().unwrap();
            assert_eq!(job.show_at, due);
            assert_eq!(
                job.generate_at.duration_since(t).as_millis(),
                match delay {
                    60 => 1,
                    150 => 30,
                    _ => 65,
                },
                "prefill must leave room for generation before the {delay} ms popup"
            );
            assert_eq!(p.conversion_job(due), Some(job));
            assert_eq!(p.conversion_job(job.deadline), None);
            if start < delay {
                let early = due - Duration::from_millis(1);
                p.step(poll(p.poll_id().unwrap()), early);
                assert_eq!(p.job(), Some(job));
                assert_eq!(p.delay(early), Some(1));
                assert!(p.collectable_job(early).is_none());
                assert!(!p.popup());
                assert_eq!(p.words(), ["一", "二"]);
                let mut failed = p.clone();
                failed.step(Event::TimerFailed(p.poll_id().unwrap()), early);
                assert!(!failed.popup() && failed.job().is_none());
            }
            assert_eq!(p.collectable_job(due), Some(job));
            p.step(poll(p.poll_id().unwrap()), due);
            assert_eq!(p.collectable_job(due), None);
            assert_eq!(p.conversion_job(job.deadline), Some(job));
            assert!(p.popup());
            assert_eq!(p.words(), ["壱"]);
        }
    }

    #[test]
    fn slow_conversion_shows_current_local_words_once_then_replaces_only_an_unselected_view() {
        let mut p = Prediction::default();
        let t = Instant::now();
        let due = t + Duration::from_millis(500);
        p.step(edit("いち", Some(Request::Normal), true), t);
        let poll = |p: &mut Prediction, now, result| {
            p.step(Event::Poll { id: p.poll_id().unwrap(), result, complete: true }, now);
        };
        poll(&mut p, t, None);
        assert!(!p.popup());
        poll(&mut p, due, None);
        let view = p.view_id();
        assert!(p.popup() && p.job().is_some());
        poll(&mut p, due + Duration::from_millis(15), None);
        assert_eq!(view, p.view_id());
        let mut selected = p.clone();
        selected.step(Event::Select { reverse: false }, due);
        assert_eq!(selected.job(), None);
        assert_eq!(selected.words(), ["一", "二"]);
        poll(&mut p, due + Duration::from_millis(30), Some(vec!["壱".into()].into()));
        assert_ne!(view, p.view_id());
        assert_eq!(p.words(), ["壱"]);
    }

    #[test]
    fn space_promotes_the_current_prefill_and_edit_releases_it_without_generating() {
        for promote in [true, false] {
            let mut work = Predictions::default();
            let now = Instant::now();
            let mut p = Prediction::default();
            p.step(edit("いち", Some(Request::Normal), true), now);
            p.step(
                Event::Poll {
                    id: p.poll_id().unwrap(),
                    result: None,
                    complete: true,
                },
                now,
            );
            let mut job = p.conversion_job(now).unwrap();
            job.generate_at = job.deadline;
            let (tx, rx) = mpsc::channel();
            work.start(job, move |_, cancel, gate, delivery| {
                tx.send(None).unwrap();
                let demanded = gate.unwrap().demand.recv_timeout(Duration::from_secs(2));
                assert_eq!(delivery.demanded.load(Ordering::Acquire), demanded.is_ok());
                tx.send(Some((demanded, cancel.load(Ordering::Relaxed))))
                    .unwrap();
                vec![]
            });
            assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), None);
            let expected = if promote {
                assert!(work.take_full(job).is_none());
                (Ok(()), false)
            } else {
                work.cancel();
                (Err(mpsc::RecvTimeoutError::Disconnected), true)
            };
            assert_eq!(
                rx.recv_timeout(Duration::from_secs(2)).unwrap(),
                Some(expected)
            );
        }
    }

    #[test]
    fn timers_are_one_shot_and_deadline_beats_result() {
        let t = Instant::now();
        let mut p = Prediction::default();
        p.step(edit("いち", Some(Request::Normal), true), t);
        let old = p.poll_id().unwrap();
        let poll = |id| Event::Poll {
            id,
            result: None,
            complete: true,
        };
        p.step(poll(old), t + Duration::from_millis(499));
        let current = p.poll_id().unwrap();
        assert_ne!(old, current);
        assert_eq!(p.delay(t), Some(500));
        let due = t + Duration::from_millis(500);
        p.step(poll(old), due);
        p.step(Event::TimerFailed(old), due);
        assert_eq!(p.poll_id(), Some(current));
        p.step(poll(current), due);
        let job = p.job().unwrap();
        p.step(
            poll(p.poll_id().unwrap()),
            job.deadline - Duration::from_millis(1),
        );
        assert_eq!(p.job(), Some(job));
        assert_eq!(p.delay(job.deadline - Duration::from_millis(1)), Some(1));
        p.step(
            Event::Poll {
                id: p.poll_id().unwrap(),
                result: Some(vec!["遅着".into()].into()),
                complete: true,
            },
            job.deadline,
        );
        assert!(p.poll_id().is_none() && p.popup());
        assert_eq!(p.words(), ["一", "二"]);
        for (reverse, index) in [(true, 1), (false, 0), (false, 1), (false, 0), (true, 1)] {
            p.step(Event::Select { reverse }, job.deadline);
            assert_eq!(p.selected(), Some(index));
        }
    }

    fn short_reading(reading: &str) -> Event {
        Event::Edit {
            reading: reading.into(),
            words: vec![],
            priors: vec![],
            request: None,
            delay_ms: 0,
            append: false,
            complete: true,
        }
    }

    #[test]
    fn deleting_to_two_kana_invalidates_live_results_even_after_retyping() {
        let t = Instant::now();
        let poll = |id, text: &str| Event::Poll {
            id,
            result: Some(vec![text.to_owned()].into()),
            complete: true,
        };
        for from in ['W', 'R', 'D'] {
            let mut p = Prediction::default();
            p.step(edit("にほん", Some(Request::Live), from != 'W'), t);
            let old = p.poll_id().unwrap();
            if from == 'D' {
                p.step(poll(old, "日本"), t);
                assert_eq!(p.full_live("にほん"), Some("日本"));
            }
            assert_eq!(state(&p), from);
            let due = t + AMBIGUOUS_PAUSE;
            let check_stale = |p: &mut Prediction, reading: &str| {
                let current = (p.view_id(), p.job(), p.poll_id());
                for stale in [poll(old, "旧結果"), Event::TimerFailed(old)] {
                    p.step(stale, due);
                    assert_eq!((p.view_id(), p.job(), p.poll_id()), current, "from {from}");
                    assert_eq!(p.reading(), reading);
                    assert!(p.prefix().is_none() && p.words().is_empty());
                }
            };
            p.step(short_reading("にほ"), t);
            assert_eq!((p.job(), p.poll_id(), p.delay(t)), (None, None, None));
            check_stale(&mut p, "にほ");
            p.step(edit("にほん", Some(Request::Live), true), due);
            let current = p.poll_id().unwrap();
            assert_ne!(current, old);
            check_stale(&mut p, "にほん");
            p.step(poll(current, "日本"), due);
            assert_eq!(p.full_live("にほん"), Some("日本"));
        }
    }

    #[test]
    fn live_dispatches_immediately_and_only_delays_ambiguous_text() {
        let t = Instant::now();
        let mut p = Prediction::default();
        let live = |r: &str, complete| edit(r, Some(Request::Live), complete);
        p.step(live("あしか", true), t);
        assert_eq!(p.delay(t), Some(110));
        assert!(p.collectable_job(t).is_none());
        let job = p.conversion_job(t).unwrap();
        assert_eq!(p.collectable_job(t + AMBIGUOUS_PAUSE), Some(job));
        p.step(short_reading("あし"), t);
        assert_eq!((p.job(), p.poll_id()), (None, None));
        p.step(live("あした", true), t);
        p.step(
            Event::Poll {
                id: p.poll_id().unwrap(),
                result: Some(vec!["明日".into()].into()),
                complete: true,
            },
            t,
        );
        assert_eq!(p.full_live("あした"), Some("明日"));
        p.step(live("あした", false), t);
        assert_eq!(state(&p), 'W');
        assert_eq!(p.delay(t), Some(110));
        let stale = p.poll_id().unwrap();
        for (reading, hold) in [
            ("あしたな", 85),
            ("あしたの", 0),
            ("あしたのか", 110),
            ("あしたのかい", 0),
        ] {
            p.step(live(reading, true), t);
            p.step(
                Event::Poll {
                    id: stale,
                    result: Some(vec!["失効".into()].into()),
                    complete: true,
                },
                t,
            );
            assert_eq!(state(&p), 'R');
            let job = p.conversion_job(t).unwrap();
            assert_eq!(
                job.show_at,
                t + Duration::from_millis(hold),
                "display hold for {reading} with accepted prefix あした"
            );
            assert_eq!(p.collectable_job(t).is_none(), hold > 0);
            assert_eq!(p.collectable_job(job.show_at), Some(job));
            assert_eq!(p.prefix().unwrap().text, "明日");
            assert!(p.words().is_empty());
        }
        p.step(Event::TimerFailed(p.poll_id().unwrap()), t);
        assert_eq!(p.prefix().unwrap().text, "明日");
        assert!(p.poll_id().is_none() && p.words().is_empty());
    }
}
