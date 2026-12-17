//! Change only the size of the next CPU team, never the search or its deadline.
use std::time::{Duration, Instant};

pub(crate) struct Parallelism {
    limit: i32,
    width: i32,
    retry: Option<Instant>,
}

impl Parallelism {
    pub(crate) fn new(limit: i32) -> Self {
        Self {
            limit,
            width: limit,
            retry: None,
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
        // Ignore short steps and require a substantial loss of scheduled CPU time.
        let next = if wall >= Duration::from_millis(16) && cpu * 3 < wall * self.width as u32 * 2 {
            (self.width / 2).max(1)
        } else if can_recover && self.retry.is_some_and(|t| now >= t) {
            self.width.saturating_mul(2).min(self.limit)
        } else {
            return None;
        };
        self.retry = (next < self.limit).then(|| now + Duration::from_secs(1));
        (std::mem::replace(&mut self.width, next) != next).then_some(next)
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
    let now = Instant::now();
    let ms = Duration::from_millis;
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
