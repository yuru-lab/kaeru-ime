//! Shared TSF and Win32 menu actions and Settings helper protocol.
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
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

// A timed-out writer may still commit. Keep the slot until it exits and discard its late reply.
pub fn bounded<T: Send + 'static>(
    busy: &'static AtomicBool,
    timeout: Duration,
    run: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    struct Slot(&'static AtomicBool);
    impl Drop for Slot {
        fn drop(&mut self) {
            self.0.store(false, Ordering::Release);
        }
    }

    if busy.swap(true, Ordering::Acquire) {
        return Err(io::ErrorKind::WouldBlock.into());
    }
    let slot = Slot(busy);
    let (tx, rx) = mpsc::channel();
    #[cfg(windows)]
    let guard = crate::DllObjectGuard::new();
    std::thread::Builder::new().spawn(move || {
        #[cfg(windows)]
        let _guard = guard;
        let result = run();
        drop(slot);
        let _ = tx.send(result);
    })?;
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
        static BUSY: AtomicBool = AtomicBool::new(false);
        let (release, wait) = mpsc::channel();
        let first = bounded(&BUSY, Duration::ZERO, move || {
            wait.recv().unwrap();
            Ok(true)
        });
        assert_eq!(first.unwrap_err().kind(), io::ErrorKind::TimedOut);
        let second = bounded(&BUSY, Duration::ZERO, || Ok(false));
        assert_eq!(second.unwrap_err().kind(), io::ErrorKind::WouldBlock);
        release.send(()).unwrap();
        let limit = std::time::Instant::now() + Duration::from_secs(2);
        while BUSY.load(Ordering::Acquire) {
            assert!(
                std::time::Instant::now() < limit,
                "worker still busy after release, check the drop guard"
            );
            std::thread::yield_now();
        }
        assert_eq!(
            bounded(&BUSY, Duration::from_secs(2), || Ok(false)).ok(),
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
