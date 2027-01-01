//! Minimal, zero-dependency, panic-safe persistent worker thread pool for row-sharded Q8 matmuls.
//!
//! Lifecycle invariants:
//! - Created only when `num_threads > 1` (1T mode spawns zero threads).
//! - Spawns `num_threads - 1` background workers; the calling thread executes chunk 0.
//! - Uses short spin-then-park (`Condvar`) so back-to-back matmuls within one conversion wake
//!   in < 1 us while idle workers consume 0% CPU between keystrokes.
//! - `Drop` sets shutdown, notifies all workers, and `.join()`s every thread so `ResidentEngine`
//!   idle unload leaves zero lingering threads.

use std::cell::UnsafeCell;
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

const WORKER_SPIN_ITERS: usize = 400;
const CALLER_SPIN_ITERS: usize = 4000;
pub(crate) const MAX_CPU_THREADS: usize = 4;

#[derive(Clone, Copy)]
struct Job {
    func: unsafe fn(*const (), usize),
    ctx: *const (),
    n_chunks: usize,
}

// SAFETY: `Job` is only published while `dispatch_lock` is held, workers only read `ctx`
// before decrementing `remaining`, and `parallel_for` waits for `remaining == 0` before
// returning (even on panic). Callers of `parallel_for` guarantee `F: Sync`.
unsafe impl Send for Job {}
unsafe impl Sync for Job {}

struct Shared {
    generation: AtomicUsize,
    remaining: AtomicUsize,
    sleepers: AtomicUsize,
    shutdown: AtomicBool,
    panicked: AtomicBool,
    job: UnsafeCell<Option<Job>>,
    /// Mutex guarding worker Condvar parking; boolean holds the shutdown flag.
    park_mu: Mutex<bool>,
    park_cv: Condvar,
}

// SAFETY: Access to `job` is strictly synchronized by `dispatch_lock` (single writer) and
// `generation` (Release) -> worker read (Acquire) -> `remaining` (Release/Acquire).
unsafe impl Sync for Shared {}

pub(crate) struct MatmulPool {
    num_threads: usize,
    dispatch_lock: Mutex<()>,
    shared: Arc<Shared>,
    workers: Vec<JoinHandle<()>>,
}

/// Resolves `cpu_threads` (`0` = Auto, `1..=4` = explicit) to an actual worker count.
/// Auto uses half of logical CPUs clamped to `1..=4`, leaving cores free for host apps while
/// delivering ~1.5x matmul speedup on multi-core laptops/desktops.
pub fn resolve_cpu_threads(setting: usize) -> usize {
    if setting == 0 {
        std::thread::available_parallelism()
            .map_or(1, |n| (n.get() / 2).clamp(1, MAX_CPU_THREADS))
    } else {
        setting.clamp(1, MAX_CPU_THREADS)
    }
}

impl MatmulPool {
    /// Creates a pool with `num_threads` total participants (`num_threads - 1` worker threads).
    /// Returns `None` when `num_threads <= 1`.
    pub(crate) fn new(num_threads: usize) -> Option<Self> {
        let n = num_threads.clamp(1, MAX_CPU_THREADS);
        if n <= 1 {
            return None;
        }
        let shared = Arc::new(Shared {
            generation: AtomicUsize::new(0),
            remaining: AtomicUsize::new(0),
            sleepers: AtomicUsize::new(0),
            shutdown: AtomicBool::new(false),
            panicked: AtomicBool::new(false),
            job: UnsafeCell::new(None),
            park_mu: Mutex::new(false),
            park_cv: Condvar::new(),
        });
        // Construct `pool` before spawning so a partial spawn error runs `Drop` and cleanly
        // joins any workers that already started.
        let mut pool = Self {
            num_threads: n,
            dispatch_lock: Mutex::new(()),
            shared: Arc::clone(&shared),
            workers: Vec::with_capacity(n - 1),
        };
        for worker_id in 1..n {
            let s = Arc::clone(&shared);
            let handle = thread::Builder::new()
                .name(format!("kaeru-matmul-{worker_id}"))
                .spawn(move || worker_loop(worker_id, s))
                .ok()?;
            pool.workers.push(handle);
        }
        Some(pool)
    }

    #[inline]
    pub(crate) fn num_threads(&self) -> usize {
        self.num_threads
    }

    /// Executes `f(chunk_idx)` for `chunk_idx in 0..n_chunks` in parallel across up to
    /// `self.num_threads` threads (caller runs chunk 0). Blocks until every chunk finishes.
    pub(crate) fn parallel_for<F>(&self, n_chunks: usize, f: F)
    where
        F: Fn(usize) + Sync,
    {
        if n_chunks == 0 {
            return;
        }
        if n_chunks == 1 {
            f(0);
            return;
        }
        assert!(
            n_chunks <= self.num_threads,
            "n_chunks ({n_chunks}) exceeds pool size ({})",
            self.num_threads
        );

        unsafe fn trampoline<F: Fn(usize) + Sync>(ctx: *const (), chunk_idx: usize) {
            // SAFETY: `ctx` points to the live `f` on `parallel_for`'s stack frame until
            // `remaining` reaches 0.
            let f = unsafe { &*(ctx as *const F) };
            f(chunk_idx);
        }

        let _guard = self
            .dispatch_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let n_workers = self.num_threads - 1;
        self.shared.panicked.store(false, Ordering::Relaxed);
        self.shared.remaining.store(n_workers, Ordering::Relaxed);
        // SAFETY: Protected by `dispatch_lock` and previous job has `remaining == 0`.
        unsafe {
            *self.shared.job.get() = Some(Job {
                func: trampoline::<F>,
                ctx: (&f as *const F) as *const (),
                n_chunks,
            });
        }
        self.shared.generation.fetch_add(1, Ordering::SeqCst);
        if self.shared.sleepers.load(Ordering::SeqCst) > 0 {
            let _park = self.shared.park_mu.lock().unwrap_or_else(|e| e.into_inner());
            self.shared.park_cv.notify_all();
        }

        // Caller executes chunk 0. Catch unwind so we ALWAYS wait for workers to finish before
        // `f` goes out of scope.
        let caller_res = std::panic::catch_unwind(AssertUnwindSafe(|| f(0)));

        let mut spins = 0usize;
        while self.shared.remaining.load(Ordering::Acquire) != 0 {
            if spins < CALLER_SPIN_ITERS {
                std::hint::spin_loop();
                spins += 1;
            } else {
                thread::yield_now();
            }
        }
        // SAFETY: All workers have finished reading `job`.
        unsafe {
            *self.shared.job.get() = None;
        }

        if let Err(payload) = caller_res {
            std::panic::resume_unwind(payload);
        }
        if self.shared.panicked.load(Ordering::Acquire) {
            panic!("kaeru matmul worker panicked");
        }
    }
}

impl Drop for MatmulPool {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::SeqCst);
        {
            let mut shutdown_flag = self.shared.park_mu.lock().unwrap_or_else(|e| e.into_inner());
            *shutdown_flag = true;
            self.shared.park_cv.notify_all();
        }
        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }
    }
}

fn worker_loop(worker_id: usize, shared: Arc<Shared>) {
    let mut seen_gen = 0usize;
    loop {
        let mut cur_gen = shared.generation.load(Ordering::Acquire);
        if cur_gen == seen_gen {
            for _ in 0..WORKER_SPIN_ITERS {
                std::hint::spin_loop();
                cur_gen = shared.generation.load(Ordering::Acquire);
                if cur_gen != seen_gen || shared.shutdown.load(Ordering::Acquire) {
                    break;
                }
            }
        }
        if cur_gen == seen_gen {
            if shared.shutdown.load(Ordering::Acquire) {
                break;
            }
            shared.sleepers.fetch_add(1, Ordering::SeqCst);
            let mut shutdown_flag = shared.park_mu.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                cur_gen = shared.generation.load(Ordering::SeqCst);
                if cur_gen != seen_gen || *shutdown_flag || shared.shutdown.load(Ordering::SeqCst) {
                    break;
                }
                shutdown_flag = shared
                    .park_cv
                    .wait(shutdown_flag)
                    .unwrap_or_else(|e| e.into_inner());
            }
            let shut = *shutdown_flag || shared.shutdown.load(Ordering::Acquire);
            drop(shutdown_flag);
            shared.sleepers.fetch_sub(1, Ordering::SeqCst);
            if cur_gen == seen_gen {
                if shut {
                    break;
                }
                continue;
            }
        }
        seen_gen = cur_gen;

        // SAFETY: `generation` advanced with Release/SeqCst after `job` was written and remains
        // immutable until `remaining` reaches 0.
        let job = unsafe { (*shared.job.get()).expect("job present for published generation") };
        if worker_id < job.n_chunks {
            let res = std::panic::catch_unwind(AssertUnwindSafe(|| unsafe {
                (job.func)(job.ctx, worker_id);
            }));
            if res.is_err() {
                shared.panicked.store(true, Ordering::Release);
            }
        }
        shared.remaining.fetch_sub(1, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::MatmulPool;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn pool_runs_all_chunks_across_generations_and_drops_cleanly() {
        assert!(MatmulPool::new(1).is_none());
        let pool = MatmulPool::new(4).expect("pool created");
        assert_eq!(pool.num_threads(), 4);
        for round in 0..32 {
            let mask = AtomicUsize::new(0);
            pool.parallel_for(4, |idx| {
                mask.fetch_or(1 << idx, Ordering::Relaxed);
            });
            assert_eq!(mask.load(Ordering::Acquire), 0b1111, "round {round}");
        }
        // Let workers park, then wake them again.
        std::thread::sleep(std::time::Duration::from_millis(2));
        let sum = AtomicUsize::new(0);
        pool.parallel_for(3, |idx| {
            sum.fetch_add(idx + 1, Ordering::Relaxed);
        });
        assert_eq!(sum.load(Ordering::Acquire), 6);
        drop(pool);
    }

    #[test]
    fn pool_propagates_worker_and_caller_panics_without_hanging() {
        let pool = MatmulPool::new(4).expect("pool created");
        let worker_panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            pool.parallel_for(4, |idx| {
                if idx == 2 {
                    panic!("simulated worker failure");
                }
            });
        }));
        assert!(worker_panic.is_err());

        let caller_panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            pool.parallel_for(4, |idx| {
                if idx == 0 {
                    panic!("simulated caller failure");
                }
            });
        }));
        assert!(caller_panic.is_err());

        // Pool remains usable after caught panics and joins cleanly on drop.
        let sum = AtomicUsize::new(0);
        pool.parallel_for(4, |idx| {
            sum.fetch_add(idx, Ordering::Relaxed);
        });
        assert_eq!(sum.load(Ordering::Acquire), 6);
    }

    #[test]
    fn resolve_cpu_threads_respects_auto_and_bounds() {
        let auto = super::resolve_cpu_threads(0);
        assert!((1..=4).contains(&auto));
        assert_eq!(super::resolve_cpu_threads(1), 1);
        assert_eq!(super::resolve_cpu_threads(2), 2);
        assert_eq!(super::resolve_cpu_threads(4), 4);
        assert_eq!(super::resolve_cpu_threads(99), 4);
    }

    #[test]
    fn pool_serializes_concurrent_callers_safely() {
        let pool = MatmulPool::new(4).expect("pool created");
        std::thread::scope(|s| {
            for caller in 0..4 {
                let p = &pool;
                s.spawn(move || {
                    for iter in 0..16 {
                        let total = AtomicUsize::new(0);
                        p.parallel_for(4, |chunk| {
                            total.fetch_add(caller * 100 + iter + chunk + 1, Ordering::Relaxed);
                        });
                        let expected = 4 * (caller * 100 + iter) + 10;
                        assert_eq!(total.load(Ordering::Acquire), expected);
                    }
                });
            }
        });
    }
}
