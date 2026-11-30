//! Recovery of a `std::sync` lock that a panic poisoned.
//!
//! The supervisor takes a poisoned lock over instead of failing every later
//! call: one panic must not leave a running child that can no longer be
//! stopped or observed. Each recovery writes one warning naming the lock and
//! clears the poison flag, so the warning marks the panic, not every later
//! access to the lock.

use std::sync::{LockResult, Mutex, MutexGuard, TryLockError};
#[cfg(any(test, target_os = "linux"))]
use std::{
    sync::{Condvar, WaitTimeoutResult},
    time::Duration,
};

/// Lock `mutex`. On a lock a panic poisoned, write one warning naming it
/// (`name`), clear the poison flag and return the guard.
pub(crate) fn lock<'a, T: ?Sized>(mutex: &'a Mutex<T>, name: &'static str) -> MutexGuard<'a, T> {
    recover(mutex, mutex.lock(), name)
}

/// [`Mutex::try_lock`] with the recovery of [`lock`]: `None` while another
/// holder has the lock.
pub(crate) fn try_lock<'a, T: ?Sized>(
    mutex: &'a Mutex<T>,
    name: &'static str,
) -> Option<MutexGuard<'a, T>> {
    match mutex.try_lock() {
        Ok(guard) => Some(guard),
        Err(TryLockError::WouldBlock) => None,
        Err(TryLockError::Poisoned(poisoned)) => Some(recover(mutex, Err(poisoned), name)),
    }
}

/// [`Condvar::wait_timeout`] with the recovery of [`lock`]. `mutex` is the
/// lock `guard` holds: the one the wait releases and takes again. Its one
/// caller, the shared `/proc` walks, exists on Linux only; tested everywhere.
#[cfg(any(test, target_os = "linux"))]
pub(crate) fn wait_timeout<'a, T>(
    condvar: &Condvar,
    mutex: &'a Mutex<T>,
    guard: MutexGuard<'a, T>,
    timeout: Duration,
    name: &'static str,
) -> (MutexGuard<'a, T>, WaitTimeoutResult) {
    recover(mutex, condvar.wait_timeout(guard, timeout), name)
}

/// The guard `result` holds, poisoned or not. A poisoned `mutex` is logged
/// and cleared while the guard is held, so a later access that finds it
/// unpoisoned writes nothing until another panic poisons it again.
fn recover<T: ?Sized, G>(mutex: &Mutex<T>, result: LockResult<G>, name: &'static str) -> G {
    result.unwrap_or_else(|poisoned| {
        tracing::warn!(lock = name, "recovered a lock that a panic poisoned");
        // Recorded before the flag is cleared: a test that reads the flag
        // cleared then finds the record.
        #[cfg(test)]
        RECOVERED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(address(mutex));
        mutex.clear_poison();
        poisoned.into_inner()
    })
}

/// The address of every lock recovered since the last
/// [`forget_recoveries`] of it. A test that poisons a lock a supervisor
/// thread also takes (the self-exit reaper polls `children` while the child
/// runs) cannot read the poison flag back: that thread may already have
/// recovered the lock and cleared it.
#[cfg(test)]
static RECOVERED: Mutex<Vec<usize>> = Mutex::new(Vec::new());

#[cfg(test)]
fn address<T: ?Sized>(mutex: &Mutex<T>) -> usize {
    std::ptr::from_ref(mutex).cast::<()>().addr()
}

/// Forget every recovery of `mutex` recorded so far (an earlier lock at the
/// same address included).
#[cfg(test)]
pub(crate) fn forget_recoveries<T: ?Sized>(mutex: &Mutex<T>) {
    let address = address(mutex);
    RECOVERED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .retain(|recovered| *recovered != address);
}

/// Whether a recovery took `mutex` over since the last
/// [`forget_recoveries`] of it.
#[cfg(test)]
pub(crate) fn was_recovered<T: ?Sized>(mutex: &Mutex<T>) -> bool {
    RECOVERED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(&address(mutex))
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    const WARNING: &str = "recovered a lock that a panic poisoned";

    /// Everything a test's `tracing` subscriber wrote.
    #[derive(Clone, Default)]
    struct CapturedLog(Arc<Mutex<Vec<u8>>>);

    impl std::io::Write for CapturedLog {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().expect("log").extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// The recovery warnings `attempt` writes, one per line, `attempt` run
    /// on this thread with a subscriber that captures them. At `TRACE`:
    /// `tracing` keeps one maximum level for every live subscriber, and a
    /// lower one could hide another test's events.
    ///
    /// `tracing` caches, per callsite and for every thread at once, whether
    /// any subscriber wants its events; the rebuild below makes every
    /// callsite ask this subscriber. The warning's callsite is first hit
    /// once per process, possibly by another test's thread with no
    /// subscriber (a reaper recovering a poisoned table), and that first
    /// registration can cache it as unwanted after the rebuild. An attempt
    /// that captured no warning therefore runs once more, after a new
    /// rebuild that first registration can no longer undo.
    fn warnings_of(attempt: impl Fn()) -> Vec<String> {
        let mut warnings = Vec::new();
        for _ in 0..2 {
            let log = CapturedLog::default();
            let writer = log.clone();
            let dispatch = tracing::Dispatch::new(
                tracing_subscriber::fmt()
                    .with_ansi(false)
                    .with_max_level(tracing::Level::TRACE)
                    .with_writer(move || writer.clone())
                    .finish(),
            );
            tracing::dispatcher::with_default(&dispatch, || {
                tracing::callsite::rebuild_interest_cache();
                attempt();
            });
            warnings = String::from_utf8_lossy(&log.0.lock().expect("log"))
                .lines()
                .filter(|line| line.contains(WARNING))
                .map(str::to_owned)
                .collect();
            if !warnings.is_empty() {
                break;
            }
        }
        warnings
    }

    /// Poison `mutex`: a thread takes it and panics while holding it.
    fn poison<T: Send>(mutex: &Mutex<T>) {
        std::thread::scope(|scope| {
            let holder = scope.spawn(|| {
                let _held = mutex.lock();
                panic!("a holder of the lock panics");
            });
            assert!(holder.join().is_err(), "the holder panicked");
        });
        assert!(mutex.is_poisoned(), "the panic poisoned the lock");
    }

    /// S5: a poisoned lock is recovered with its data, the poison flag is
    /// cleared, and one warning names the lock; the next access is silent.
    #[test]
    fn a_poisoned_lock_is_recovered_with_one_warning_naming_it() {
        let warnings = warnings_of(|| {
            let mutex = Mutex::new(7_u32);
            super::forget_recoveries(&mutex);
            poison(&mutex);
            assert_eq!(*super::lock(&mutex, "children"), 7, "the lock's data");
            assert!(!mutex.is_poisoned(), "the recovery cleared the flag");
            assert!(super::was_recovered(&mutex), "the recovery is recorded");
            assert_eq!(*super::lock(&mutex, "children"), 7);
        });
        assert_eq!(warnings.len(), 1, "one warning per panic: {warnings:?}");
        assert!(
            warnings[0].contains("WARN") && warnings[0].contains(r#"lock="children""#),
            "the warning names the lock: {warnings:?}"
        );
    }

    /// An unpoisoned lock is taken without a warning; the recovery of a
    /// poisoned one after it shows a warning would have been captured.
    #[test]
    fn an_unpoisoned_lock_writes_no_warning() {
        let warnings = warnings_of(|| {
            let quiet = Mutex::new(());
            drop(super::lock(&quiet, "quiet"));
            let control = Mutex::new(());
            poison(&control);
            drop(super::lock(&control, "control"));
        });
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains(r#"lock="control""#), "{warnings:?}");
    }

    /// `try_lock`: `None` while held, and a poisoned lock is recovered as
    /// `lock` recovers it.
    #[test]
    fn try_lock_recovers_a_poisoned_lock_and_yields_none_while_held() {
        let mutex = Mutex::new(3_u32);
        let held = mutex.lock().expect("unpoisoned");
        assert!(super::try_lock(&mutex, "children").is_none(), "held");
        drop(held);

        let warnings = warnings_of(|| {
            poison(&mutex);
            let value = super::try_lock(&mutex, "children").map(|guard| *guard);
            assert_eq!(value, Some(3));
            assert!(!mutex.is_poisoned(), "the recovery cleared the flag");
        });
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains(r#"lock="children""#), "{warnings:?}");
    }

    /// `wait_timeout`: a lock poisoned while the waiter waits is recovered
    /// when the wait takes it again.
    #[test]
    fn wait_timeout_recovers_a_lock_poisoned_during_the_wait() {
        let warnings = warnings_of(|| {
            let mutex = Mutex::new(false);
            let condvar = Condvar::new();
            std::thread::scope(|scope| {
                let mut ready = mutex.lock().expect("unpoisoned");
                // Takes the lock only once the wait below released it.
                let poisoner = scope.spawn(|| {
                    let mut ready = mutex.lock().expect("unpoisoned");
                    *ready = true;
                    condvar.notify_all();
                    panic!("a holder of the lock panics");
                });
                while !*ready {
                    (ready, _) = super::wait_timeout(
                        &condvar,
                        &mutex,
                        ready,
                        Duration::from_secs(10),
                        "walks",
                    );
                }
                drop(ready);
                assert!(poisoner.join().is_err(), "the holder panicked");
            });
            assert!(!mutex.is_poisoned(), "the recovery cleared the flag");
        });
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains(r#"lock="walks""#), "{warnings:?}");
    }
}
