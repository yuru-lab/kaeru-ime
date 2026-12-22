//! Shared TSF and Win32 menu actions and Settings helper protocol.
use std::io;
use std::sync::{mpsc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

pub const HIRAGANA: u32 = 1;
pub const DIRECT: u32 = 2;
pub const LIVE_ON: u32 = 3;
pub const LIVE_OFF: u32 = 4;
pub const SETTINGS: u32 = 10;

#[derive(Debug, PartialEq)]
pub enum Mark {
    None,
    Radio,
    Checked,
    Disabled,
    Separator,
}

pub type Item = (u32, Mark, &'static str);

pub fn items(direct: bool, live: Option<bool>) -> [Item; 6] {
    [
        (
            HIRAGANA,
            if direct { Mark::None } else { Mark::Radio },
            "ひらがな (あ)",
        ),
        (
            DIRECT,
            if direct { Mark::Radio } else { Mark::None },
            "直接入力 (A)",
        ),
        (0, Mark::Separator, ""),
        match live {
            Some(true) => (LIVE_OFF, Mark::Checked, "ライブ変換"),
            Some(false) => (LIVE_ON, Mark::None, "ライブ変換"),
            None => (
                0,
                Mark::Disabled,
                "変換方式を取得できません。設定で確認してください",
            ),
        },
        (0, Mark::Separator, ""),
        (SETTINGS, Mark::None, "Kaeru IME 設定..."),
    ]
}

pub fn argument(target: Option<bool>) -> &'static str {
    match target {
        None => "--live-conversion-read",
        Some(true) => "--live-conversion-on",
        Some(false) => "--live-conversion-off",
    }
}

pub fn confirmed(target: Option<bool>, exit: Option<i32>) -> Option<bool> {
    match exit {
        Some(10) if target != Some(true) => Some(false),
        Some(11) if target != Some(false) => Some(true),
        _ => None,
    }
}

type Worker = Mutex<Option<JoinHandle<()>>>;
pub static LAUNCH: Worker = Mutex::new(None);
pub static PREFERENCE: Worker = Mutex::new(None);

fn exited(worker: &JoinHandle<()>) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::{HANDLE, WAIT_OBJECT_0};
        use windows::Win32::System::Threading::WaitForSingleObject;

        // Rust's is_finished can be true while the thread is still returning through the DLL.
        unsafe { WaitForSingleObject(HANDLE(worker.as_raw_handle()), 0) == WAIT_OBJECT_0 }
    }
    #[cfg(not(windows))]
    worker.is_finished()
}

fn available(worker: &Worker) -> Option<MutexGuard<'_, Option<JoinHandle<()>>>> {
    let mut slot = worker.try_lock().ok()?;
    if slot.as_ref().is_some_and(|thread| !exited(thread)) {
        return None;
    }
    *slot = None;
    Some(slot)
}

pub fn workers_idle() -> bool {
    available(&LAUNCH).is_some() && available(&PREFERENCE).is_some()
}

pub fn bounded<T: Send + 'static>(
    worker: &Worker,
    timeout: Duration,
    run: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    let mut slot = available(worker).ok_or(io::ErrorKind::WouldBlock)?;
    let (tx, rx) = mpsc::channel();
    *slot = Some(std::thread::Builder::new().spawn(move || {
        let _ = tx.send(run());
    })?);
    drop(slot);
    rx.recv_timeout(timeout).map_err(|err| match err {
        mpsc::RecvTimeoutError::Timeout => io::ErrorKind::TimedOut,
        mpsc::RecvTimeoutError::Disconnected => io::ErrorKind::BrokenPipe,
    })?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_confirmed_helper_results_count_as_success() {
        assert_eq!(argument(None), "--live-conversion-read");
        assert_eq!(argument(Some(false)), "--live-conversion-off");
        assert_eq!(argument(Some(true)), "--live-conversion-on");
        for (code, enabled) in [(10, false), (11, true)] {
            assert_eq!(confirmed(None, Some(code)), Some(enabled));
            assert_eq!(confirmed(Some(enabled), Some(code)), Some(enabled));
            assert_eq!(confirmed(Some(!enabled), Some(code)), None);
        }
        for code in [None, Some(0), Some(1), Some(12)] {
            for target in [None, Some(false), Some(true)] {
                assert_eq!(
                    confirmed(target, code),
                    None,
                    "unexpected helper exit {code:?}"
                );
            }
        }
    }

    #[test]
    fn timed_out_worker_cannot_be_retried_or_answer_a_new_request() {
        struct LateResult(mpsc::Sender<()>, mpsc::Receiver<()>);
        impl Drop for LateResult {
            fn drop(&mut self) {
                self.0.send(()).unwrap();
                self.1.recv().unwrap();
            }
        }
        let launch = LAUNCH.try_lock().unwrap();
        assert!(
            !workers_idle(),
            "a launch in progress must prevent DLL unload"
        );
        drop(launch);
        let (release, wait) = mpsc::channel();
        let (dropping, dropped) = mpsc::channel();
        let (finish, exiting) = mpsc::channel();
        let first = bounded(&PREFERENCE, Duration::ZERO, move || {
            wait.recv().unwrap();
            Ok(LateResult(dropping, exiting))
        });
        assert_eq!(first.err().unwrap().kind(), io::ErrorKind::TimedOut);
        let second = bounded(&PREFERENCE, Duration::ZERO, || Ok(false));
        assert_eq!(second.unwrap_err().kind(), io::ErrorKind::WouldBlock);
        release.send(()).unwrap();
        dropped.recv_timeout(Duration::from_secs(2)).unwrap();
        #[cfg(windows)]
        assert_eq!(
            crate::DllCanUnloadNow(),
            windows::Win32::Foundation::S_FALSE
        );
        let busy = !workers_idle();
        finish.send(()).unwrap();
        assert!(
            busy,
            "the DLL could unload while the worker was dropping its late reply"
        );
        let limit = std::time::Instant::now() + Duration::from_secs(2);
        while !workers_idle() {
            assert!(
                std::time::Instant::now() < limit,
                "worker still busy after release, check the thread exit signal"
            );
            std::thread::yield_now();
        }
        assert!(
            PREFERENCE.try_lock().unwrap().is_none(),
            "finished thread handle was retained"
        );
        assert_eq!(
            bounded(&PREFERENCE, Duration::from_secs(2), || Ok(false)).ok(),
            Some(false)
        );
    }

    #[test]
    fn conversion_check_and_target_are_independent_of_input_mode() {
        for direct in [false, true] {
            for (live, conversion) in [
                (Some(true), (LIVE_OFF, Mark::Checked, "ライブ変換")),
                (Some(false), (LIVE_ON, Mark::None, "ライブ変換")),
                (
                    None,
                    (
                        0,
                        Mark::Disabled,
                        "変換方式を取得できません。設定で確認してください",
                    ),
                ),
            ] {
                let rows = items(direct, live);
                assert_eq!(rows[0].1, if direct { Mark::None } else { Mark::Radio });
                assert_eq!(rows[1].1, if direct { Mark::Radio } else { Mark::None });
                assert_eq!(rows[3], conversion, "saved live conversion was {live:?}");
                assert_eq!(
                    rows.last(),
                    Some(&(SETTINGS, Mark::None, "Kaeru IME 設定..."))
                );
            }
        }
    }
}
