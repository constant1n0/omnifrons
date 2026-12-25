//! `write_executable` scripts run at once, even while other threads of the
//! test process fork (#330).
//!
//! `ETXTBSY` is a race, so this stresses it: spawner threads fork
//! short-lived children in a loop while the test writes fresh scripts and
//! runs each one at once. Writing with `std::fs::write` and a `chmod`
//! instead of the helper fails the same loop on Linux.

#![cfg(target_os = "linux")]

use std::io::ErrorKind;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use omnifrons_test_fakes::write_executable;

const SCRIPTS: usize = 400;
const SPAWNERS: usize = 4;
const BUDGET: Duration = Duration::from_secs(20);

/// Sets `stop` when dropped, so the spawners end and the scope can join
/// them even when the script loop panics: a failure is reported, never a
/// hang.
struct StopOnDrop<'a>(&'a AtomicBool);

impl Drop for StopOnDrop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// Of the fresh scripts written by `write` and run once each while
/// spawners forked (at most `SCRIPTS`, within `BUDGET`): how many ran and
/// how many failed with `ETXTBSY`.
fn busy_first_runs(write: impl Fn(&Path)) -> (usize, usize) {
    let dir = std::env::temp_dir().join(format!("omnifrons-etxtbsy-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch directory");
    let stop = AtomicBool::new(false);
    let started = Instant::now();
    let mut ran = 0;
    let mut busy = 0;
    std::thread::scope(|scope| {
        for _ in 0..SPAWNERS {
            scope.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    let _ = Command::new("true").status();
                }
            });
        }
        let _stop = StopOnDrop(&stop);
        for i in 0..SCRIPTS {
            if started.elapsed() > BUDGET {
                break;
            }
            let path = dir.join(format!("script-{i}.sh"));
            write(&path);
            ran += 1;
            match Command::new(&path).status() {
                Ok(status) => assert!(status.success(), "the script runs"),
                Err(error) if error.kind() == ErrorKind::ExecutableFileBusy => busy += 1,
                Err(error) => panic!("the script cannot run: {error}"),
            }
        }
    });
    std::fs::remove_dir_all(&dir).expect("scratch directory removed");
    (ran, busy)
}

#[test]
fn a_script_written_by_the_helper_is_never_busy_while_other_threads_fork() {
    let (ran, busy) = busy_first_runs(|path| write_executable(path, "#!/bin/sh\nexit 0\n"));
    assert!(
        ran >= SCRIPTS / 4,
        "the stress ran only {ran} of {SCRIPTS} scripts within {BUDGET:?}"
    );
    assert_eq!(busy, 0, "no first run failed with ETXTBSY");
}
