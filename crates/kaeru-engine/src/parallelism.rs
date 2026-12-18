//! Change only the size of the next CPU team, never the search or its deadline.
use std::time::{Duration, Instant};

pub(crate) struct Parallelism {
    limit: i32,
    width: i32,
    retry: Option<Instant>,
    raised: Option<Instant>,
}

impl Parallelism {
    pub(crate) fn new(limit: i32) -> Self {
        let probe = limit > 2 && process_time().is_some();
        Self {
            limit,
            width: if probe { 2 } else { limit },
            retry: probe.then(Instant::now),
            raised: None,
        }
    }

    pub(crate) fn width(&self) -> i32 {
        self.width
    }

    pub(crate) fn start(&self) -> Option<(Instant, Duration)> {
        (self.limit > 1)
            .then(process_time)
            .flatten()
            .map(|cpu| (Instant::now(), cpu))
    }

    pub(crate) fn finish(
        &mut self,
        start: Option<(Instant, Duration)>,
        can_recover: bool,
    ) -> Option<i32> {
        let (begin, before) = start?;
        let now = Instant::now();
        let wall = now.duration_since(begin);
        let cpu = process_time()?.checked_sub(before)?;
        self.observe(now, wall, cpu, can_recover)
    }

    fn observe(
        &mut self,
        now: Instant,
        wall: Duration,
        cpu: Duration,
        can_recover: bool,
    ) -> Option<i32> {
        let previous = self.width;
        let settle = Duration::from_millis(250);
        if wall >= Duration::from_millis(16) && cpu * 3 < wall * self.width as u32 * 2 {
            // A short dip can still leave more than one core available for completion.
            if previous == 2 && cpu > wall && wall < Duration::from_millis(32) {
                return None;
            }
            let failed = self
                .raised
                .take()
                .is_some_and(|at| now.duration_since(at) < Duration::from_secs(1));
            let delay = if failed {
                Duration::from_secs(2)
            } else if previous == 1 {
                Duration::from_secs(1)
            } else {
                settle
            };
            self.width = (previous / 2).max(1);
            self.retry = self.retry.max(Some(now + delay));
        } else if can_recover && self.retry.is_some_and(|t| now >= t) {
            self.raised = Some(now);
            self.width = previous.saturating_mul(2).min(self.limit);
            self.retry = (self.width < self.limit).then(|| now + settle);
        }
        (previous != self.width).then_some(self.width)
    }
}

#[cfg(unix)]
fn process_time() -> Option<Duration> {
    let mut ts = std::mem::MaybeUninit::uninit();
    // SAFETY: clock_gettime initializes the timespec on success.
    let t = unsafe {
        if libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, ts.as_mut_ptr()) != 0 {
            return None;
        }
        ts.assume_init()
    };
    Some(Duration::new(t.tv_sec as u64, t.tv_nsec as u32))
}

#[cfg(windows)]
fn process_time() -> Option<Duration> {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn GetProcessTimes(
            process: *mut c_void,
            created: *mut u64,
            exited: *mut u64,
            kernel: *mut u64,
            user: *mut u64,
        ) -> i32;
    }
    let (mut created, mut exited, mut kernel, mut user) = (0, 0, 0, 0);
    // SAFETY: each FILETIME is two DWORDs. The current process handle is borrowed.
    let ok = unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    (ok != 0).then(|| Duration::from_micros((kernel + user) / 10))
}

#[test]
fn contention_reduces_width_and_recovery_is_bounded() {
    let mut p = Parallelism::new(4);
    let ms = Duration::from_millis;
    let warmed = Instant::now();
    assert_eq!(p.observe(warmed, ms(12), ms(24), true), Some(4));
    let now = warmed + ms(1000);
    assert_eq!(p.observe(now, ms(12), ms(18), true), None);
    assert_eq!(p.observe(now, ms(40), ms(150), true), None);
    assert_eq!(p.observe(now, ms(40), ms(100), false), Some(2));
    assert_eq!(p.observe(now, ms(24), ms(24), true), Some(1));
    assert_eq!(p.observe(now, ms(12), ms(12), true), None);
    assert_eq!(p.observe(now + ms(1000), ms(12), ms(12), false), None);
    assert_eq!(p.observe(now + ms(1100), ms(12), ms(12), true), Some(2));
    assert_eq!(p.observe(now + ms(2200), ms(12), ms(24), true), Some(4));
    assert_eq!(p.observe(now + ms(3300), ms(12), ms(48), true), None);
    assert!(Parallelism::new(1).start().is_none());
}

#[test]
fn short_stall_recovers_on_prefill_but_failed_probe_backs_off() {
    let mut p = Parallelism::new(4);
    let ms = Duration::from_millis;
    let warmed = Instant::now();
    assert_eq!(p.observe(warmed, ms(12), ms(24), true), Some(4));
    let start = warmed + ms(1000);
    let mut step = |at, cpu, prefill| p.observe(start + ms(at), ms(20), ms(cpu), prefill);
    assert_eq!(step(0, 35, false), Some(2));
    assert_eq!(step(249, 40, true), None);
    assert_eq!(step(250, 40, false), None);
    assert_eq!(step(251, 40, true), Some(4));
    assert_eq!(step(300, 35, false), Some(2));
    assert_eq!(step(2299, 40, true), None);
    assert_eq!(step(2300, 40, true), Some(4));
    assert_eq!(step(5300, 35, true), Some(2));
    assert_eq!(step(5550, 40, true), Some(4));
}

#[test]
fn single_worker_contention_cannot_shorten_failed_probe_backoff() {
    let mut p = Parallelism::new(2);
    let start = Instant::now();
    let ms = Duration::from_millis;
    let mut step = |at, cpu| p.observe(start + ms(at), ms(20), ms(cpu), true);
    assert_eq!(step(0, 20), Some(1));
    assert_eq!(step(250, 20), Some(2));
    assert_eq!(step(300, 20), Some(1));
    assert_eq!(step(400, 10), None);
    assert_eq!(step(1400, 20), None);
    assert_eq!(step(2299, 20), None);
    assert_eq!(step(2300, 20), Some(2));
}

#[test]
fn cold_prefill_uses_two_workers_and_a_cascade_preserves_backoff() {
    let mut p = Parallelism::new(4);
    assert_eq!(p.width(), 2);
    let start = Instant::now();
    let ms = Duration::from_millis;
    let mut step = |at, cpu, primary| p.observe(start + ms(at), ms(20), ms(cpu), primary);
    assert_eq!(step(0, 40, false), None);
    assert_eq!(step(5, 40, true), Some(4));
    assert_eq!(step(50, 35, false), Some(2));
    assert_eq!(step(70, 20, false), Some(1));
    assert_eq!(step(320, 20, true), None);
    assert_eq!(step(2049, 20, true), None);
    assert_eq!(step(2050, 20, true), Some(2));
}

#[test]
fn partial_capacity_neither_serializes_nor_expands_two_workers() {
    let mut p = Parallelism::new(4);
    let now = Instant::now();
    let ms = Duration::from_millis;
    assert_eq!(p.observe(now, ms(20), ms(24), true), None);
    assert_eq!(p.width(), 2);
    assert_eq!(p.observe(now, ms(20), ms(20), false), Some(1));
    let mut p = Parallelism::new(2);
    assert_eq!(p.observe(now, ms(32), ms(38), false), Some(1));
}
