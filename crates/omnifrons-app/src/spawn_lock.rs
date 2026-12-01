//! The process-wide spawn lock, owned here because every crate that starts
//! a child process depends on this one: the supervisor (`finish_spawn`,
//! its pty and memfd steps) and the Git adapter (`GitCli`'s one spawn).

use std::sync::{Mutex, MutexGuard};

/// Keeps every `fork` in this process apart from every moment a thread
/// holds a descriptor that is not yet close-on-exec (the supervisor's
/// `openpty` and sealed memfd; on macOS std's `pipe`, which has no
/// `pipe2`). A child forked in such a moment inherits that descriptor,
/// and so does everything it starts (ssh, credential helpers). Without it
/// `openpty`'s non-atomic close-on-exec step leaked a pty, mostly the
/// master, into 62 of 15600 concurrent spawns (13 of 13 runs); 0 of 3600
/// single-threaded.
///
/// Every spawn site in the process takes it: a new one must too. The
/// remaining `Command::new` sites outside these crates are test code or
/// standalone binaries. COST: a spawn that never returns blocks every
/// other spawn in the process, not only itself.
///
/// Guards no data, so a panic while held must never poison later spawns:
/// [`spawn_lock`] takes it as the panic left it. The supervisor wraps
/// this static in its own recovery, which also logs the poisoning.
pub static SPAWN_LOCK: Mutex<()> = Mutex::new(());

/// Acquires [`SPAWN_LOCK`] for one spawn or one not-yet-close-on-exec
/// step, recovering it silently (and clearing the flag) after a panic.
pub fn spawn_lock() -> MutexGuard<'static, ()> {
    SPAWN_LOCK.lock().unwrap_or_else(|poisoned| {
        SPAWN_LOCK.clear_poison();
        poisoned.into_inner()
    })
}

#[cfg(test)]
mod tests {
    use super::{SPAWN_LOCK, spawn_lock};

    #[test]
    fn a_panic_while_the_lock_is_held_never_poisons_a_later_spawn() {
        let panicked = std::thread::spawn(|| {
            let _held = spawn_lock();
            panic!("a spawn step panicked");
        })
        .join();
        assert!(panicked.is_err());
        drop(spawn_lock());
        assert!(!SPAWN_LOCK.is_poisoned());
    }
}
