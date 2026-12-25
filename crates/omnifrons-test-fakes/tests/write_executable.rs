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

/// How many of `SCRIPTS` fresh scripts, written by `write` and run once
/// each, failed with `ETXTBSY` while spawners forked.
fn busy_first_runs(write: impl Fn(&Path)) -> usize {
    let dir = std::env::temp_dir().join(format!("omnifrons-etxtbsy-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("scratch directory");
    let stop = AtomicBool::new(false);
    let started = Instant::now();
    let mut busy = 0;
    std::thread::scope(|scope| {
        for _ in 0..SPAWNERS {
            scope.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    let _ = Command::new("true").status();
                }
            });
        }
        for i in 0..SCRIPTS {
            if started.elapsed() > BUDGET {
                break;
            }
            let path = dir.join(format!("script-{i}.sh"));
            write(&path);
            match Command::new(&path).status() {
                Ok(status) => assert!(status.success(), "the script runs"),
                Err(error) if error.kind() == ErrorKind::ExecutableFileBusy => busy += 1,
                Err(error) => panic!("the script cannot run: {error}"),
            }
        }
        stop.store(true, Ordering::Relaxed);
    });
    std::fs::remove_dir_all(&dir).expect("scratch directory removed");
    busy
}

#[test]
fn a_script_written_by_the_helper_is_never_busy_while_other_threads_fork() {
    let busy = busy_first_runs(|path| write_executable(path, "#!/bin/sh\nexit 0\n"));
    assert_eq!(busy, 0, "no first run failed with ETXTBSY");
}
