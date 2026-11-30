//! Recovery of a `std::sync` lock that a panic poisoned.
//!
//! The shell takes a poisoned lock over instead of failing every later
//! command: one panic in a command body must not leave every later command
//! failing until restart. Each recovery writes one warning naming the lock
//! and clears the poison flag, so the warning marks the panic, not every
//! later access to the lock.
//!
//! The device log's own lock (`device_log::EventLine`) does not come here:
//! it is the log's writer, and a warning written from it would re-enter it.

use std::sync::{Condvar, LockResult, Mutex, MutexGuard, WaitTimeoutResult};
use std::time::Duration;

/// Lock `mutex`. On a lock a panic poisoned, write one warning naming it
/// (`name`), clear the poison flag and return the guard.
pub(crate) fn lock<'a, T: ?Sized>(mutex: &'a Mutex<T>, name: &'static str) -> MutexGuard<'a, T> {
    recover(mutex, mutex.lock(), name)
}

/// [`Condvar::wait_timeout`] with the recovery of [`lock`]. `mutex` is the
/// lock `guard` holds: the one the wait releases and takes again.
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
        mutex.clear_poison();
        poisoned.into_inner()
    })
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;

    use crate::ipc::commands::poison;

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
    /// any subscriber wants its events, and one maximum level; the rebuild
    /// below makes both ask this subscriber. Two writes can still land
    /// after it, each at most once per process: the warning callsite's
    /// first registration, possibly by another test's thread with no
    /// subscriber (a command test recovering a poisoned lock), and the
    /// rebuild of the device log's `ERROR`-level test, made while its
    /// subscriber was the only one. An attempt that captured no warning
    /// therefore runs again after a new rebuild, up to three attempts.
    fn warnings_of(attempt: impl Fn()) -> Vec<String> {
        let mut warnings = Vec::new();
        for _ in 0..3 {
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

    /// S5: a poisoned lock is recovered with its data, the poison flag is
    /// cleared, and one warning names the lock; the next access is silent.
    #[test]
    fn a_poisoned_lock_is_recovered_with_one_warning_naming_it() {
        let warnings = warnings_of(|| {
            let mutex = Mutex::new(7_u32);
            poison(&mutex);
            assert_eq!(*super::lock(&mutex, "runs"), 7, "the lock's data");
            assert!(!mutex.is_poisoned(), "the recovery cleared the flag");
            assert_eq!(*super::lock(&mutex, "runs"), 7);
        });
        assert_eq!(warnings.len(), 1, "one warning per panic: {warnings:?}");
        assert!(
            warnings[0].contains("WARN") && warnings[0].contains(r#"lock="runs""#),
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
                        "run_tracker",
                    );
                }
                drop(ready);
                assert!(poisoner.join().is_err(), "the holder panicked");
            });
            assert!(!mutex.is_poisoned(), "the recovery cleared the flag");
        });
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(
            warnings[0].contains(r#"lock="run_tracker""#),
            "{warnings:?}"
        );
    }
}
