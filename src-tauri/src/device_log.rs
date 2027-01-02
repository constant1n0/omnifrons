//! The device log: the shell's own `tracing` events, written to a file in
//! the app's local data directory so a problem on a user's device leaves a
//! trace after the app is closed.
//!
//! One file per launch, `<app local data dir>/logs/omnifrons-<seconds>-
//! <nanoseconds>-<pid>.log`, named by the launch time since the Unix epoch
//! (both parts unpadded) and the process id. The directory is mode `0700`
//! and each file `0600` on Unix; Windows keeps the default ACLs of the
//! user's data directory. The log is local: nothing reads it back, and it
//! is not part of any checkpoint, brief or bundle.
//!
//! # Lines
//!
//! One line per event in `tracing-subscriber`'s plain `fmt` format (UTC
//! timestamp, level, target, message and fields, no ANSI colours). Records
//! sent through the `log` crate, as Tauri and its dependencies send theirs,
//! are bridged into the same subscriber (`tracing-log`) and written the
//! same way, under their own target and without their source file or line.
//! Every line passes through [`scrub_secrets`] before it is written, so a
//! value that looks like a credential is replaced by `<redacted>`, as in a
//! checkpoint. The scrub is a heuristic (RSP-001 D6): it cannot prove a
//! line holds no secret. It knows a credential only by its shape where it
//! is written whole, so a secret split across two fields
//! (`key=sk- rest=abcdefghij`) is outside it and is written as it is.
//!
//! # Level
//!
//! [`LEVEL_VAR`] (`OMNIFRONS_LOG`) names the most verbose level written:
//! `error`, `warn`, `info`, `debug` or `trace`, exactly. Unset, or any other
//! value, means [`DEFAULT_LEVEL`] (`warn`). The `log` bridge takes the same
//! level, so a `log` record is written exactly when an event of its level
//! would be.
//!
//! # Limits
//!
//! A file holds at most [`MAX_LOG_BYTES`] of scrubbed lines, the
//! [`TRUNCATION_MARKER`] included: the first line that would not leave room
//! for the marker is replaced by it, and later lines are dropped. Only the
//! newest [`RETAINED_LOGS`] logs are kept, this launch's included; older
//! ones are deleted at startup ([`DeviceLog::prune`]). A name the module
//! never writes is neither counted nor deleted.
//!
//! # Failures
//!
//! No thread that logs ever waits for the file: each scrubbed line is queued
//! and one writer thread per log writes them, in the order they were queued
//! (S18: a stalled disk must not hold up a stop, a shutdown or an exit).
//! The queue holds at most [`MAX_PENDING_BYTES`] of lines; a line that would
//! pass it is dropped, and the writer says how many were dropped before the
//! next line it writes ([`DROPPED_LINES`]). The panic hook
//! (`crate::install_panic_hook`) and the supervisor's shutdown at the exit
//! wait for the queue to reach the file for at most [`FINAL_FLUSH`]
//! ([`flush_within`]). So a line can be lost when the file stalls: past the
//! queue's bound, still queued when that wait ends and the process exits,
//! or queued when the process is killed. A log that cannot be created leaves the app
//! running without one ([`install`] returns the reason); one refused
//! because another subscriber was installed first removes its file, so no
//! empty log is left behind. A `log` bridge that cannot be installed leaves
//! the log on, with a warning in it, and a failed write or delete is
//! dropped: logging never stops the app.

use std::collections::VecDeque;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, PoisonError, Weak};
use std::time::{Duration, Instant, SystemTime};

use omnifrons_domain::redaction::scrub_secrets;
use tracing::level_filters::LevelFilter;
use tracing_subscriber::fmt::MakeWriter;

use crate::harness_log::{self, PruneReport};

/// The log directory's name under the app's local data directory.
pub const DIR_NAME: &str = "logs";
/// The most bytes one log file holds, the truncation marker included.
pub const MAX_LOG_BYTES: u64 = 8 * 1024 * 1024;
/// How many logs are kept, this launch's included.
pub const RETAINED_LOGS: usize = 16;
/// The environment variable that sets the level.
pub const LEVEL_VAR: &str = "OMNIFRONS_LOG";
/// The level when [`LEVEL_VAR`] is unset or holds an unknown value.
pub const DEFAULT_LEVEL: LevelFilter = LevelFilter::WARN;
/// The last line of a log that reached [`MAX_LOG_BYTES`].
pub const TRUNCATION_MARKER: &str =
    "omnifrons: this log reached its size cap; later events are not written\n";
/// The most bytes of scrubbed lines queued for a log's writer thread.
pub const MAX_PENDING_BYTES: usize = 1024 * 1024;
/// The most the panic hook and the shutdown at the exit wait for the queue
/// to reach the file.
pub const FINAL_FLUSH: Duration = Duration::from_millis(500);
/// Written before the next line after some were dropped at the queue's
/// bound: `omnifrons: <n> log lines were dropped while the log could not
/// keep up`.
pub const DROPPED_LINES: &str = "log lines were dropped while the log could not keep up";
/// A log file name is `omnifrons-<seconds>-<nanoseconds>-<pid>.log`.
const NAME_PREFIX: &str = "omnifrons-";
const NAME_SUFFIX: &str = ".log";

/// Why the device log is off for this launch. Carries the I/O error kind
/// only: its text never names a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceLogError {
    /// The directory or the file could not be created.
    Io(io::ErrorKind),
    /// Another `tracing` subscriber was installed first.
    AlreadyInstalled,
}

impl std::fmt::Display for DeviceLogError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(kind) => write!(f, "the device log could not be created: {kind}"),
            Self::AlreadyInstalled => f.write_str("another tracing subscriber is installed"),
        }
    }
}

impl std::error::Error for DeviceLogError {}

impl From<io::Error> for DeviceLogError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.kind())
    }
}

/// The level [`LEVEL_VAR`]'s value names: `error`, `warn`, `info`, `debug`
/// or `trace`, exactly; `None` or any other value is [`DEFAULT_LEVEL`].
#[must_use]
pub fn level_from(value: Option<&str>) -> LevelFilter {
    match value {
        Some("error") => LevelFilter::ERROR,
        Some("warn") => LevelFilter::WARN,
        Some("info") => LevelFilter::INFO,
        Some("debug") => LevelFilter::DEBUG,
        Some("trace") => LevelFilter::TRACE,
        _ => DEFAULT_LEVEL,
    }
}

/// This launch's open log: its directory, its file name and the
/// `tracing` dispatcher that writes to it.
pub struct DeviceLog {
    dir: PathBuf,
    file_name: String,
    dispatch: tracing::Dispatch,
}

impl DeviceLog {
    /// Create `<base>/logs` owner-only if missing and this launch's file in
    /// it (exclusive, `0600` on Unix), and build the dispatcher that writes
    /// events up to `level` to it. Nothing is installed.
    ///
    /// # Errors
    ///
    /// Returns [`DeviceLogError::Io`] if the directory or the file cannot
    /// be created.
    pub fn open(base: &Path, level: LevelFilter) -> Result<Self, DeviceLogError> {
        Self::open_at(
            base,
            level,
            SystemTime::now(),
            std::process::id(),
            MAX_LOG_BYTES,
        )
    }

    fn open_at(
        base: &Path,
        level: LevelFilter,
        now: SystemTime,
        pid: u32,
        cap: u64,
    ) -> Result<Self, DeviceLogError> {
        let dir = base.join(DIR_NAME);
        harness_log::create_owner_only_dir(&dir)?;
        // A clock before the epoch names the log `omnifrons-0-0-<pid>.log`.
        let since_epoch = now
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        let file_name = format!(
            "{NAME_PREFIX}{}-{}-{pid}{NAME_SUFFIX}",
            since_epoch.as_secs(),
            since_epoch.subsec_nanos()
        );
        let file = harness_log::create_owner_only_file(&dir.join(&file_name))?;
        Ok(Self {
            dir,
            file_name,
            dispatch: dispatch_over(Box::new(file), level, cap),
        })
    }

    /// Delete the oldest logs so that this launch's and the newest
    /// `RETAINED_LOGS - 1` others remain ([`RETAINED_LOGS`] in all), in
    /// [`retention_order`]: a log dated more than five minutes after this
    /// launch (written while the clock ran ahead, before it was set back)
    /// counts as older than every other log, so a lasting rewind prunes
    /// those first instead of every launch made after it, while a clock
    /// stepped back by less than that orders every log by its name, so the
    /// oldest goes and never a recent one. This launch's file is never
    /// counted or deleted, even when a clock set back makes its name the
    /// oldest, and a name the module never writes is left alone.
    pub fn prune(&self) -> PruneReport {
        let own = self.file_name.as_str();
        let launched = order_key(own).map(|(seconds, nanos, _)| (seconds, nanos));
        harness_log::prune_oldest(
            &self.dir,
            RETAINED_LOGS - 1,
            |name| {
                if name == own {
                    return None;
                }
                Some(retention_order(order_key(name)?, launched))
            },
            "a device log",
        )
    }
}

/// How far past this launch's seconds a log's may run and still count as
/// dated at or before it: a clock stepped back by less than this orders
/// the logs written before the step by their names, as if it had not
/// moved.
const FUTURE_MARGIN_SECONDS: u64 = 300;

/// The order prune deletes in, oldest first: a log whose seconds run more
/// than [`FUTURE_MARGIN_SECONDS`] past `launched` (this launch's seconds
/// and nanoseconds) before every other log, and either group by the
/// numbers of its name.
fn retention_order(key: (u64, u64, u64), launched: Option<(u64, u64)>) -> (bool, (u64, u64, u64)) {
    let present =
        launched.is_none_or(|(seconds, _)| key.0 <= seconds.saturating_add(FUTURE_MARGIN_SECONDS));
    (present, key)
}

/// The numbers of a log file name `omnifrons-<seconds>-<nanoseconds>-<pid>.log`,
/// or `None` for any name the module does not write: each number as
/// [`harness_log::written_number`] reads it.
fn order_key(file_name: &str) -> Option<(u64, u64, u64)> {
    let stem = file_name
        .strip_prefix(NAME_PREFIX)?
        .strip_suffix(NAME_SUFFIX)?;
    let mut parts = stem.split('-');
    let key = (
        harness_log::written_number(parts.next()?)?,
        harness_log::written_number(parts.next()?)?,
        harness_log::written_number(parts.next()?)?,
    );
    parts.next().is_none().then_some(key)
}

/// The dispatcher that formats events up to `level` and queues each
/// scrubbed line for a writer thread that writes it to `out`, within `cap`
/// bytes.
fn dispatch_over(out: Box<dyn Write + Send>, level: LevelFilter, cap: u64) -> tracing::Dispatch {
    let shared = Arc::new(Shared::default());
    let sink = Sink {
        out,
        written: 0,
        cap,
        truncated: false,
    };
    let writer = Arc::clone(&shared);
    let spawned = std::thread::Builder::new()
        .name("omnifrons-device-log".to_string())
        .spawn(move || write_queued(&writer, sink));
    if spawned.is_ok() {
        lock(&LOGS).push(Arc::downgrade(&shared));
    } else {
        // No writer: every line is dropped rather than ever waiting.
        lock(&shared.queue).closed = true;
    }
    tracing::Dispatch::new(
        tracing_subscriber::fmt()
            .with_max_level(level)
            .with_ansi(false)
            .with_writer(LineWriter { shared })
            .finish(),
    )
}

/// Every log whose writer thread runs, for [`flush_within`].
static LOGS: Mutex<Vec<Weak<Shared>>> = Mutex::new(Vec::new());

/// A lock, as a panicking holder left it.
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The queue between the threads that log and a log's writer thread.
#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    /// Notified when a line is queued or the log closes.
    queued: Condvar,
    /// Notified when the writer wrote what it took.
    written: Condvar,
}

#[derive(Default)]
struct Queue {
    lines: VecDeque<Vec<u8>>,
    bytes: usize,
    /// Lines dropped at the bound since the writer last took the queue.
    dropped: u64,
    /// Lines queued (a pending drop count counts as one), and lines the
    /// writer has written (or failed to), ever.
    pushed: u64,
    done: u64,
    /// The dispatcher is gone: the writer ends once the queue is empty.
    closed: bool,
}

impl Shared {
    /// Queue `line`, or drop it when the queue would pass its bound or has
    /// no writer. Never waits for the file.
    /// A dropped line wakes the writer, and the count it owes is one more
    /// line for [`flush_within`] to wait for, so the count reaches the file
    /// by itself, within the final flush.
    fn push(&self, line: Vec<u8>) {
        let mut queue = lock(&self.queue);
        if queue.closed {
            return;
        }
        if queue.bytes + line.len() > MAX_PENDING_BYTES {
            if queue.dropped == 0 {
                queue.pushed += 1;
            }
            queue.dropped += 1;
            drop(queue);
            self.queued.notify_one();
            return;
        }
        queue.bytes += line.len();
        queue.pushed += 1;
        queue.lines.push_back(line);
        drop(queue);
        self.queued.notify_one();
    }

    /// Wait until every line queued before this call is written, until
    /// `deadline` at the latest; whether it was.
    fn flush_until(&self, deadline: Instant) -> bool {
        let mut queue = lock(&self.queue);
        let target = queue.pushed;
        while queue.done < target {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            queue = self
                .written
                .wait_timeout(queue, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        true
    }
}

/// The writer thread: take what is queued, in order, and write it; first
/// the count of lines dropped since the last take, if any.
fn write_queued(shared: &Shared, mut sink: Sink) {
    loop {
        let (lines, dropped) = {
            let mut queue = lock(&shared.queue);
            while queue.lines.is_empty() && queue.dropped == 0 && !queue.closed {
                queue = shared
                    .queued
                    .wait(queue)
                    .unwrap_or_else(PoisonError::into_inner);
            }
            if queue.lines.is_empty() && queue.dropped == 0 && queue.closed {
                return;
            }
            queue.bytes = 0;
            (
                std::mem::take(&mut queue.lines),
                std::mem::take(&mut queue.dropped),
            )
        };
        if dropped > 0 {
            sink.commit(format!("omnifrons: {dropped} {DROPPED_LINES}\n").as_bytes());
        }
        let taken = lines.len() as u64 + u64::from(dropped > 0);
        for line in lines {
            sink.commit(&line);
        }
        lock(&shared.queue).done += taken;
        shared.written.notify_all();
    }
}

/// Wait for every open log's queue to reach its file, for at most
/// `timeout` in all; whether every one did. The panic hook and the
/// shutdown at the exit call it with [`FINAL_FLUSH`]; nothing else waits
/// for the file.
pub fn flush_within(timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    let logs: Vec<Arc<Shared>> = {
        let mut logs = lock(&LOGS);
        logs.retain(|log| log.strong_count() > 0);
        logs.iter().filter_map(Weak::upgrade).collect()
    };
    logs.iter().all(|log| log.flush_until(deadline))
}

/// The file and how much of the cap it used: the writer thread's own.
struct Sink {
    out: Box<dyn Write + Send>,
    /// Bytes handed to `out`, written or not, so the file never holds more.
    written: u64,
    cap: u64,
    truncated: bool,
}

impl Sink {
    /// Write one scrubbed line, or the marker in its place when the line
    /// would not leave room for it. A failed write is dropped.
    fn commit(&mut self, line: &[u8]) {
        if self.truncated {
            return;
        }
        let marker = TRUNCATION_MARKER.as_bytes();
        let room = self.cap.saturating_sub(self.written);
        let bytes = if line.len() as u64 + marker.len() as u64 <= room {
            line
        } else {
            self.truncated = true;
            if marker.len() as u64 > room {
                return;
            }
            marker
        };
        self.written += bytes.len() as u64;
        let _ = self.out.write_all(bytes);
    }
}

/// The `fmt` layer's writer: one [`EventLine`] per event. Dropped with the
/// dispatcher's last clone, it closes the queue, and the writer ends once
/// what is queued is written.
struct LineWriter {
    shared: Arc<Shared>,
}

impl Drop for LineWriter {
    fn drop(&mut self) {
        lock(&self.shared.queue).closed = true;
        self.shared.queued.notify_one();
    }
}

impl<'a> MakeWriter<'a> for LineWriter {
    type Writer = EventLine<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        EventLine {
            shared: &self.shared,
            bytes: Vec::new(),
        }
    }
}

/// One event's formatted text, scrubbed and queued as a whole when the
/// layer drops it, so a secret is never split across two writes.
struct EventLine<'a> {
    shared: &'a Shared,
    bytes: Vec<u8>,
}

impl Write for EventLine<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Drop for EventLine<'_> {
    fn drop(&mut self) {
        if self.bytes.is_empty() {
            return;
        }
        let line = scrub_secrets(&String::from_utf8_lossy(&self.bytes));
        self.shared.push(line.into_bytes());
    }
}

/// Open this launch's log under `base` at the level [`LEVEL_VAR`] names,
/// install it as the process's `tracing` subscriber, bridge the `log`
/// crate's records at or above that level into it, then prune older logs
/// (after the install, so a failed delete is logged into it). A bridge that
/// cannot be installed, because another `log` logger was set first, leaves
/// the device log on and says so in it.
///
/// # Errors
///
/// Returns why the log is off: the directory or the file could not be
/// created, or another subscriber was installed first (the file is then
/// removed, and nothing is bridged or pruned). The caller goes on without
/// a log.
pub fn install(base: &Path) -> Result<(), DeviceLogError> {
    let level = level_from(std::env::var(LEVEL_VAR).ok().as_deref());
    install_with(
        base,
        level,
        |dispatch| tracing::dispatcher::set_global_default(dispatch).is_ok(),
        bridge_log_records,
    )
}

/// [`install`] with its two process-wide steps passed in, so a test never
/// takes the real ones: `set_global` installs the dispatcher and says
/// whether it took, and `bridge` forwards `log` records at or above the
/// level and says whether it could.
fn install_with(
    base: &Path,
    level: LevelFilter,
    set_global: impl FnOnce(tracing::Dispatch) -> bool,
    bridge: impl FnOnce(LevelFilter) -> bool,
) -> Result<(), DeviceLogError> {
    let log = DeviceLog::open(base, level)?;
    if !set_global(log.dispatch.clone()) {
        let path = log.dir.join(&log.file_name);
        // The file closes with the dispatcher's last clone, so the log is
        // dropped before the remove: on Windows an open file's name can
        // outlive its delete until the file is closed. A remove that fails
        // leaves the empty file for a later launch to prune.
        drop(log);
        let _ = std::fs::remove_file(path);
        return Err(DeviceLogError::AlreadyInstalled);
    }
    if !bridge(level) {
        tracing::warn!("`log` records are not bridged: another logger is installed");
    }
    log.prune();
    Ok(())
}

/// Install the process's `log` logger that forwards each record at or above
/// `level` to the `tracing` subscriber, so Tauri's and its dependencies'
/// records reach the device log, scrubbed like every line. `false` when
/// another `log` logger was set first.
fn bridge_log_records(level: LevelFilter) -> bool {
    tracing_log::LogTracer::builder()
        .with_max_level(tracing_log::AsLog::as_log(&level))
        .init()
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use std::time::Duration;

    struct Temp(PathBuf);

    impl Temp {
        fn new(label: &str) -> Self {
            use std::sync::atomic::{AtomicU64, Ordering};
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let n = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "omnifrons-shell-device-log-{}-{label}-{n}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).expect("fixture dir");
            Self(dir)
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn at(secs: u64) -> SystemTime {
        SystemTime::UNIX_EPOCH + Duration::from_secs(secs)
    }

    fn path_of(log: &DeviceLog) -> PathBuf {
        log.dir.join(&log.file_name)
    }

    /// The file's text once what was queued reached it (bounded).
    fn text_of(log: &DeviceLog) -> String {
        assert!(
            flush_within(Duration::from_secs(10)),
            "the queue reached the file"
        );
        std::fs::read_to_string(path_of(log)).expect("log readable")
    }

    /// Run `f` with `dispatch` as this thread's subscriber. A callsite is
    /// cached as uninteresting when first hit with no subscriber; the
    /// rebuild makes every callsite ask `dispatch` again (the same note as
    /// the supervisor's test helper `logged`).
    fn logged(dispatch: &tracing::Dispatch, f: impl FnOnce()) {
        tracing::dispatcher::with_default(dispatch, || {
            tracing::callsite::rebuild_interest_cache();
            f();
        });
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .expect("dir readable")
            .map(|entry| {
                entry
                    .expect("entry")
                    .file_name()
                    .into_string()
                    .expect("utf-8")
            })
            .collect();
        names.sort();
        names
    }

    // Rule 1: the default level writes a warning, at once, and drops debug.

    #[test]
    fn at_the_default_level_a_warning_reaches_the_file_at_once_and_info_and_debug_do_not() {
        let temp = Temp::new("default");
        let log = DeviceLog::open(&temp.0, level_from(None)).expect("open");
        logged(&log.dispatch, || {
            tracing::warn!(attempt = 3, "the workspace probe timed out");
            // On the file once the queue is flushed, while the log is still
            // open, as a panic's line must be.
            let text = text_of(&log);
            assert!(
                text.contains(" WARN ") && text.contains("the workspace probe timed out attempt=3"),
                "{text}"
            );
            tracing::info!("an info line");
            tracing::debug!("a debug line");
            tracing::error!("an error line");
        });
        let text = text_of(&log);
        assert_eq!(text.lines().count(), 2, "{text}");
        assert!(
            text.contains(" ERROR ") && text.contains("an error line"),
            "{text}"
        );
        assert!(!text.contains("an info line"), "{text}");
        assert!(!text.contains("a debug line"), "{text}");
        assert!(text.ends_with('\n'), "each event is one whole line");
    }

    #[test]
    fn the_panic_hook_report_is_in_the_file_when_the_panic_unwinds() {
        let temp = Temp::new("panic");
        let log = DeviceLog::open(&temp.0, DEFAULT_LEVEL).expect("open");
        crate::install_panic_hook();
        logged(&log.dispatch, || {
            let unwound = std::panic::catch_unwind(|| panic!("device log probe panic"));
            assert!(unwound.is_err());
        });
        // Back to the default hook for the rest of the test binary.
        drop(std::panic::take_hook());
        let text = text_of(&log);
        assert!(
            text.contains(" ERROR ")
                && text.contains("panic_message=\"device log probe panic\"")
                && text.contains(": panic"),
            "{text}"
        );
    }

    #[test]
    fn after_a_lasting_rewind_future_dated_logs_are_pruned_first() {
        let temp = Temp::new("rewind");
        let dir = temp.0.join(DIR_NAME);
        std::fs::create_dir(&dir).expect("dir");
        // The launch before this one, after the clock was set back, and
        // sixteen logs written while it ran ahead, beyond the margin.
        std::fs::write(dir.join("omnifrons-49-0-1.log"), b"").expect("previous launch");
        for seconds in 1_000..1_016 {
            std::fs::write(dir.join(format!("omnifrons-{seconds}-0-1.log")), b"")
                .expect("future-dated");
        }
        let log =
            DeviceLog::open_at(&temp.0, DEFAULT_LEVEL, at(50), 2, MAX_LOG_BYTES).expect("open");
        let report = log.prune();
        assert_eq!(report.deleted, 2);
        let names = names_in(&dir);
        assert_eq!(names.len(), RETAINED_LOGS, "{names:?}");
        for kept in ["omnifrons-49-0-1.log", "omnifrons-50-0-2.log"] {
            assert!(
                names.iter().any(|name| name == kept),
                "{kept} is kept: {names:?}"
            );
        }
        for pruned in ["omnifrons-1000-0-1.log", "omnifrons-1001-0-1.log"] {
            assert!(
                !names.iter().any(|name| name == pruned),
                "{pruned} goes first: {names:?}"
            );
        }
    }

    /// A clock stepped back briefly: the newest logs were written in the
    /// five minutes before the step, so their seconds run up to 300 after
    /// this launch's. They count as present, so prune deletes the oldest
    /// log and never one of those recent ones.
    #[test]
    fn after_a_brief_step_back_the_oldest_log_is_pruned_and_the_recent_ones_kept() {
        let temp = Temp::new("brief-step");
        let dir = temp.0.join(DIR_NAME);
        std::fs::create_dir(&dir).expect("dir");
        for seconds in 10..18 {
            std::fs::write(dir.join(format!("omnifrons-{seconds}-0-1.log")), b"").expect("old");
        }
        // Up to 300 s after this launch, the last one by 999,999,999 ns.
        let recent = [
            "omnifrons-1090-0-1.log",
            "omnifrons-1120-0-1.log",
            "omnifrons-1150-0-1.log",
            "omnifrons-1180-0-1.log",
            "omnifrons-1210-0-1.log",
            "omnifrons-1240-0-1.log",
            "omnifrons-1270-0-1.log",
            "omnifrons-1300-999999999-1.log",
        ];
        for name in recent {
            std::fs::write(dir.join(name), b"").expect("recent");
        }
        let log =
            DeviceLog::open_at(&temp.0, DEFAULT_LEVEL, at(1_000), 2, MAX_LOG_BYTES).expect("open");
        let report = log.prune();
        assert_eq!(report.deleted, 1);
        let names = names_in(&dir);
        assert!(
            !names.iter().any(|name| name == "omnifrons-10-0-1.log"),
            "the oldest log goes: {names:?}"
        );
        for kept in recent.iter().chain(&["omnifrons-1000-0-2.log"]) {
            assert!(
                names.iter().any(|name| name == kept),
                "{kept} is kept: {names:?}"
            );
        }
        assert_eq!(names.len(), RETAINED_LOGS, "{names:?}");
    }

    #[test]
    fn a_log_is_dated_after_this_launch_only_beyond_the_margin() {
        assert_eq!(FUTURE_MARGIN_SECONDS, 300);
        let launched = Some((1_000, 500));
        let within = (1_300, 999_999_999, 1);
        let beyond = (1_301, 0, 1);
        assert_eq!(retention_order(within, launched), (true, within));
        assert_eq!(retention_order(beyond, launched), (false, beyond));
        assert!(
            retention_order(within, launched) > retention_order((999, 0, 1), launched),
            "within the margin, a later log sorts newer"
        );
        let last = (u64::MAX, 5, 1);
        assert_eq!(
            retention_order(last, Some((u64::MAX - 1, 0))),
            (true, last),
            "the margin saturates"
        );
        assert_eq!(
            retention_order(beyond, None),
            (true, beyond),
            "without a launch time every log is present"
        );
    }

    #[test]
    fn the_log_is_one_file_per_launch_under_logs_named_by_launch_time() {
        let temp = Temp::new("name");
        // 500 ns: a multiple of Windows' 100 ns clock tick, so the name is
        // the same on every platform.
        let now = at(1_700_000_000) + Duration::from_nanos(500);
        let log = DeviceLog::open_at(&temp.0, DEFAULT_LEVEL, now, 42, MAX_LOG_BYTES).expect("open");
        assert_eq!(log.dir, temp.0.join("logs"));
        assert_eq!(log.file_name, "omnifrons-1700000000-500-42.log");
        assert!(path_of(&log).is_file());
        let later =
            DeviceLog::open_at(&temp.0, DEFAULT_LEVEL, now, 43, MAX_LOG_BYTES).expect("second");
        assert_eq!(
            names_in(&log.dir),
            [
                "omnifrons-1700000000-500-42.log".to_string(),
                "omnifrons-1700000000-500-43.log".to_string()
            ],
            "a second launch gets its own file"
        );
        drop(later);
    }

    // Rule 2: `OMNIFRONS_LOG` sets the level; an unknown value means warn.

    #[test]
    fn the_level_variable_names_one_of_five_levels_and_anything_else_means_warn() {
        assert_eq!(LEVEL_VAR, "OMNIFRONS_LOG");
        assert_eq!(level_from(Some("error")), LevelFilter::ERROR);
        assert_eq!(level_from(Some("warn")), LevelFilter::WARN);
        assert_eq!(level_from(Some("info")), LevelFilter::INFO);
        assert_eq!(level_from(Some("debug")), LevelFilter::DEBUG);
        assert_eq!(level_from(Some("trace")), LevelFilter::TRACE);
        for unknown in [
            None,
            Some(""),
            Some("verbose"),
            Some("off"),
            Some("DEBUG"),
            Some(" debug"),
            Some("debug\n"),
            Some("omnifrons=debug"),
        ] {
            assert_eq!(level_from(unknown), LevelFilter::WARN, "{unknown:?}");
        }
    }

    #[test]
    fn a_raised_level_writes_debug_and_a_lowered_level_drops_warnings() {
        let temp = Temp::new("levels");
        let raised =
            DeviceLog::open_at(&temp.0, level_from(Some("debug")), at(1), 1, MAX_LOG_BYTES)
                .expect("raised");
        logged(&raised.dispatch, || {
            tracing::debug!("debug is now on");
            tracing::trace!("trace stays off");
        });
        let text = text_of(&raised);
        assert!(
            text.contains(" DEBUG ") && text.contains("debug is now on"),
            "{text}"
        );
        assert!(!text.contains("trace stays off"), "{text}");

        let lowered =
            DeviceLog::open_at(&temp.0, level_from(Some("error")), at(2), 1, MAX_LOG_BYTES)
                .expect("lowered");
        logged(&lowered.dispatch, || {
            tracing::warn!("a warning is now off");
            tracing::error!("errors stay on");
        });
        let text = text_of(&lowered);
        assert!(!text.contains("a warning is now off"), "{text}");
        assert!(text.contains("errors stay on"), "{text}");
    }

    // Rule 3: every line is scrubbed before it is written.

    #[test]
    fn secret_shaped_values_are_scrubbed_before_they_are_written() {
        let temp = Temp::new("scrub");
        let log = DeviceLog::open(&temp.0, DEFAULT_LEVEL).expect("open");
        let hex = "0123456789abcdef".repeat(4) + "ff";
        logged(&log.dispatch, || {
            tracing::warn!("authorization: s3cr3t-value");
            tracing::warn!(header = "Bearer tok.en-123456", "a request was refused");
            tracing::error!(blob = %hex, "a long run");
        });
        let text = text_of(&log);
        assert!(!text.contains("s3cr3t-value"), "{text}");
        assert!(!text.contains("tok.en-123456"), "{text}");
        assert!(!text.contains(&hex), "{text}");
        assert!(text.contains("authorization: <redacted>"), "{text}");
        assert!(text.contains("header=\"Bearer <redacted>\""), "{text}");
        // `=` is a token character of the long-run rule, so the field name
        // goes with the value.
        assert!(text.contains("a long run <redacted>"), "{text}");
        assert_eq!(text.lines().count(), 3, "{text}");
        assert_eq!(
            omnifrons_domain::redaction::scrub_secrets(&text),
            text,
            "the file holds only scrubbed text"
        );
    }

    // Rule 4: at most 8 MiB per file, then the truncation marker.

    #[test]
    fn a_log_never_exceeds_8_mib_and_ends_with_the_truncation_marker() {
        assert_eq!(MAX_LOG_BYTES, 8 * 1024 * 1024);
        let temp = Temp::new("cap");
        let log = DeviceLog::open(&temp.0, DEFAULT_LEVEL).expect("open");
        // Words, not one long run: a run of 40 token characters would be
        // scrubbed to `<redacted>`.
        let filler = "lorem ipsum dolor ".repeat(55);
        logged(&log.dispatch, || {
            for n in 0..9_000 {
                tracing::warn!(n, "{filler}");
            }
            tracing::warn!("after the cap");
        });
        let size = std::fs::metadata(path_of(&log)).expect("meta").len();
        assert!(size <= MAX_LOG_BYTES, "{size}");
        assert!(
            size > MAX_LOG_BYTES - 2048,
            "the log filled up first: {size}"
        );
        let text = text_of(&log);
        assert!(
            text.ends_with(TRUNCATION_MARKER),
            "the marker is the last line"
        );
        assert_eq!(text.matches(TRUNCATION_MARKER).count(), 1);
        assert!(!text.contains("after the cap"));
    }

    #[test]
    fn the_cap_counts_the_scrubbed_bytes() {
        let temp = Temp::new("scrubbedcap");
        let secret = "ab".repeat(150);
        let event = || tracing::warn!("digest {secret}");
        // Measure the scrubbed line on a log with room to spare.
        let probe =
            DeviceLog::open_at(&temp.0, DEFAULT_LEVEL, at(1), 1, MAX_LOG_BYTES).expect("probe");
        logged(&probe.dispatch, event);
        assert!(flush_within(Duration::from_secs(10)), "flushed");
        let line = std::fs::metadata(path_of(&probe)).expect("meta").len();
        assert!(line < 300, "the 300-character run is scrubbed: {line}");

        // Room for exactly one scrubbed line and the marker: the raw line,
        // 300 characters longer, would not fit.
        let cap = line + TRUNCATION_MARKER.len() as u64;
        let log = DeviceLog::open_at(&temp.0, DEFAULT_LEVEL, at(2), 1, cap).expect("open");
        logged(&log.dispatch, event);
        let text = text_of(&log);
        assert_eq!(text.len() as u64, line, "the scrubbed line fits: {text}");
        assert!(!text.contains(TRUNCATION_MARKER));
        logged(&log.dispatch, event);
        let text = text_of(&log);
        assert_eq!(text.len() as u64, cap);
        assert!(text.ends_with(TRUNCATION_MARKER), "{text}");
    }

    #[test]
    fn a_failed_write_neither_panics_nor_stops_later_lines() {
        #[derive(Clone, Default)]
        struct FailsFirst(Arc<Mutex<(bool, Vec<u8>)>>);
        impl Write for FailsFirst {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                let mut state = self.0.lock().expect("state");
                if !state.0 {
                    state.0 = true;
                    return Err(io::Error::from(io::ErrorKind::StorageFull));
                }
                state.1.extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let out = FailsFirst::default();
        let dispatch = dispatch_over(Box::new(out.clone()), DEFAULT_LEVEL, MAX_LOG_BYTES);
        logged(&dispatch, || {
            tracing::warn!("lost to a full disk");
            tracing::warn!("written once there is room");
        });
        assert!(flush_within(Duration::from_secs(10)), "flushed");
        let state = out.0.lock().expect("state");
        let text = String::from_utf8_lossy(&state.1);
        assert!(!text.contains("lost to a full disk"), "{text}");
        assert!(text.contains("written once there is room"), "{text}");
    }

    // Rule 5: the newest 16 are kept; foreign names are left alone.

    #[test]
    fn only_the_newest_16_logs_are_kept_and_foreign_names_are_neither_counted_nor_deleted() {
        assert_eq!(RETAINED_LOGS, 16);
        let temp = Temp::new("prune");
        // Twenty earlier launches, named by the module itself.
        for secs in 1..=20 {
            drop(
                DeviceLog::open_at(&temp.0, DEFAULT_LEVEL, at(secs), 7, MAX_LOG_BYTES)
                    .expect("seed"),
            );
        }
        let dir = temp.0.join(DIR_NAME);
        let foreign = [
            "omnifrons-+1-0-7.log",
            "omnifrons-007-0-7.log",
            "omnifrons-1-00-7.log",
            "omnifrons--1-0-7.log",
            "omnifrons-1-0.log",
            "omnifrons-1-0-7-0.log",
            "omnifrons-1-0-7.txt",
            "omnifrons-1-0-7.log.bak",
            "omnifrons-1-0-٧.log",
            "omnifrons-99999999999999999999-0-7.log",
            "omnifrons- 1-0-7.log",
            "notes.txt",
        ];
        for name in foreign {
            std::fs::write(dir.join(name), b"not ours\n").expect("foreign");
        }
        let log =
            DeviceLog::open_at(&temp.0, DEFAULT_LEVEL, at(100), 7, MAX_LOG_BYTES).expect("open");
        let report = log.prune();
        assert_eq!(
            report,
            PruneReport {
                scanned: 20,
                deleted: 5,
                failed: 0
            },
            "this launch's log is not counted: 15 others are kept beside it"
        );
        let mut expected: Vec<String> = (6..=20)
            .map(|secs| format!("omnifrons-{secs}-0-7.log"))
            .chain(std::iter::once("omnifrons-100-0-7.log".to_string()))
            .chain(foreign.iter().map(ToString::to_string))
            .collect();
        expected.sort();
        assert_eq!(names_in(&dir), expected);
    }

    #[test]
    fn the_zero_value_is_one_of_ours_and_this_launch_is_kept_even_when_its_name_is_oldest() {
        let temp = Temp::new("pruneclock");
        let dir = temp.0.join(DIR_NAME);
        std::fs::create_dir_all(&dir).expect("dir");
        // `0` is written for a clock before the epoch: it parses as ours.
        std::fs::write(dir.join("omnifrons-0-0-0.log"), b"").expect("zero");
        for secs in 1_010..1_030 {
            std::fs::write(dir.join(format!("omnifrons-{secs}-0-1.log")), b"").expect("seed");
        }
        // A clock set back beyond the margin: this launch's name sorts
        // before every seeded one, which are now dated after it and so go
        // first.
        let log =
            DeviceLog::open_at(&temp.0, DEFAULT_LEVEL, at(5), 2, MAX_LOG_BYTES).expect("open");
        let report = log.prune();
        assert_eq!(report.scanned, 21, "the zero-named log is counted as ours");
        assert_eq!(report.deleted, 6);
        assert!(path_of(&log).exists(), "the live log is never deleted");
        assert!(
            dir.join("omnifrons-0-0-0.log").exists(),
            "dated before this launch, it outlasts the future-dated ones"
        );
        assert!(!dir.join("omnifrons-1015-0-1.log").exists());
        assert!(dir.join("omnifrons-1016-0-1.log").exists());
        assert_eq!(names_in(&dir).len(), RETAINED_LOGS);
    }

    // Rule 6: owner-only on Unix.

    #[cfg(unix)]
    #[test]
    fn the_directory_is_0700_and_the_file_0600_even_over_a_wider_directory() {
        use std::os::unix::fs::PermissionsExt;
        let temp = Temp::new("modes");
        let dir = temp.0.join(DIR_NAME);
        std::fs::create_dir(&dir).expect("dir");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).expect("widen");
        let log = DeviceLog::open(&temp.0, DEFAULT_LEVEL).expect("open");
        let mode =
            |path: &Path| std::fs::metadata(path).expect("meta").permissions().mode() & 0o777;
        assert_eq!(mode(&dir), 0o700);
        assert_eq!(mode(&path_of(&log)), 0o600);
    }

    // Rule 7: a log that cannot be opened leaves the app running.

    #[test]
    fn a_directory_that_cannot_be_created_returns_an_error_and_writes_nothing() {
        let temp = Temp::new("blocked");
        let blocker = temp.0.join("not-a-dir");
        std::fs::write(&blocker, b"a file where the data directory should be").expect("blocker");
        assert!(matches!(
            DeviceLog::open(&blocker, DEFAULT_LEVEL),
            Err(DeviceLogError::Io(_))
        ));
        assert!(matches!(install(&blocker), Err(DeviceLogError::Io(_))));
        assert_eq!(
            names_in(&temp.0),
            ["not-a-dir".to_string()],
            "nothing was created"
        );
        assert_eq!(
            std::fs::read(&blocker).expect("blocker"),
            b"a file where the data directory should be"
        );

        // `logs` itself taken by a file.
        let base = temp.0.join("base");
        std::fs::create_dir(&base).expect("base");
        std::fs::write(base.join(DIR_NAME), b"").expect("logs as a file");
        assert!(matches!(install(&base), Err(DeviceLogError::Io(_))));
        assert_eq!(names_in(&base), [DIR_NAME.to_string()]);
    }

    #[test]
    fn a_file_that_cannot_be_opened_returns_an_error() {
        let temp = Temp::new("taken");
        let dir = temp.0.join(DIR_NAME);
        std::fs::create_dir(&dir).expect("dir");
        // The name this launch would write is already a directory.
        std::fs::create_dir(dir.join("omnifrons-3-0-9.log")).expect("taken");
        let opened = DeviceLog::open_at(&temp.0, DEFAULT_LEVEL, at(3), 9, MAX_LOG_BYTES);
        assert!(matches!(opened, Err(DeviceLogError::Io(_))));
        // Unix reports the taken name as `AlreadyExists`; Windows refuses a
        // directory under a file's name with a kind of its own.
        #[cfg(unix)]
        assert!(matches!(
            opened,
            Err(DeviceLogError::Io(io::ErrorKind::AlreadyExists))
        ));
        assert_eq!(names_in(&dir), ["omnifrons-3-0-9.log".to_string()]);
    }

    // Rule 8: an install that another subscriber refused leaves no file;
    // one that took writes to its file, bridges `log` records and prunes.
    // Both through `install_with`, never the real global setter.

    #[test]
    fn a_refused_install_leaves_no_log_file_and_bridges_and_prunes_nothing() {
        let temp = Temp::new("refused");
        let dir = temp.0.join(DIR_NAME);
        std::fs::create_dir(&dir).expect("dir");
        for secs in 1..=RETAINED_LOGS as u64 {
            std::fs::write(dir.join(format!("omnifrons-{secs}-0-1.log")), b"").expect("seed");
        }
        let before = names_in(&dir);
        let result = install_with(
            &temp.0,
            DEFAULT_LEVEL,
            |_dispatch| false,
            |_| panic!("a refused install bridges nothing"),
        );
        assert_eq!(result, Err(DeviceLogError::AlreadyInstalled));
        assert_eq!(
            names_in(&dir),
            before,
            "no log file is left behind, and no older log is pruned"
        );
    }

    #[test]
    fn an_install_that_takes_writes_to_its_file_bridges_at_its_level_and_prunes() {
        let temp = Temp::new("installed");
        let dir = temp.0.join(DIR_NAME);
        std::fs::create_dir(&dir).expect("dir");
        let seeded: Vec<String> = (1..=RETAINED_LOGS as u64)
            .map(|secs| format!("omnifrons-{secs}-0-1.log"))
            .collect();
        for name in &seeded {
            std::fs::write(dir.join(name), b"").expect("seed");
        }
        let mut installed = None;
        let mut bridged = None;
        let result = install_with(
            &temp.0,
            level_from(Some("info")),
            |dispatch| {
                installed = Some(dispatch);
                true
            },
            |level| {
                bridged = Some(level);
                true
            },
        );
        assert_eq!(result, Ok(()));
        assert_eq!(
            bridged,
            Some(LevelFilter::INFO),
            "`log` records are bridged at the log's own level"
        );
        let dispatch = installed.expect("the dispatcher is installed");
        logged(&dispatch, || tracing::info!("written by the installed log"));
        let names = names_in(&dir);
        assert_eq!(
            names.len(),
            RETAINED_LOGS,
            "older logs are pruned: {names:?}"
        );
        assert!(!names.contains(&seeded[0]), "{names:?}");
        let own: Vec<&String> = names.iter().filter(|name| !seeded.contains(name)).collect();
        assert_eq!(own.len(), 1, "{names:?}");
        assert!(flush_within(Duration::from_secs(10)), "flushed");
        let text = std::fs::read_to_string(dir.join(own[0])).expect("own log");
        assert!(text.contains("written by the installed log"), "{text}");
    }

    #[test]
    fn a_bridge_that_cannot_be_installed_leaves_the_log_on_and_says_so_in_it() {
        let temp = Temp::new("nobridge");
        let mut installed = None;
        let mut scope = None;
        let result = install_with(
            &temp.0,
            DEFAULT_LEVEL,
            |dispatch| {
                // This thread's default, as the global would be, so the
                // install's own warning reaches the file.
                scope = Some(tracing::dispatcher::set_default(&dispatch));
                tracing::callsite::rebuild_interest_cache();
                installed = Some(dispatch);
                true
            },
            |_| false,
        );
        drop(scope);
        assert_eq!(result, Ok(()));
        let dispatch = installed.expect("the dispatcher is installed");
        logged(&dispatch, || tracing::warn!("still written"));
        let dir = temp.0.join(DIR_NAME);
        let names = names_in(&dir);
        assert_eq!(names.len(), 1, "{names:?}");
        assert!(flush_within(Duration::from_secs(10)), "flushed");
        let text = std::fs::read_to_string(dir.join(&names[0])).expect("own log");
        assert!(
            text.contains(" WARN ") && text.contains("`log` records are not bridged"),
            "{text}"
        );
        assert!(text.contains("still written"), "{text}");
    }

    #[test]
    fn bridged_log_records_at_or_above_the_level_are_written_scrubbed_under_their_target() {
        use tracing_log::log::{Level, Log as _, Record};
        let temp = Temp::new("bridge");
        let log = DeviceLog::open_at(&temp.0, level_from(Some("info")), at(1), 1, MAX_LOG_BYTES)
            .expect("open");
        let bridge = tracing_log::LogTracer::new();
        logged(&log.dispatch, || {
            for (level, text) in [
                (Level::Warn, "authorization: s3cr3t-value"),
                (Level::Info, "the webview loaded"),
                (Level::Debug, "a debug record"),
            ] {
                bridge.log(
                    &Record::builder()
                        .level(level)
                        .target("tao::platform")
                        .module_path(Some("tao::platform"))
                        .file(Some("/build/host/tao/src/platform.rs"))
                        .line(Some(7))
                        .args(format_args!("{text}"))
                        .build(),
                );
            }
        });
        let text = text_of(&log);
        assert!(
            text.contains("WARN tao::platform: authorization: <redacted>"),
            "{text}"
        );
        assert!(
            text.contains("INFO tao::platform: the webview loaded"),
            "{text}"
        );
        assert!(!text.contains("s3cr3t-value"), "{text}");
        assert!(!text.contains("a debug record"), "{text}");
        assert!(
            !text.contains("/build/host") && !text.contains("log."),
            "the record's source location is not written: {text}"
        );
        assert_eq!(text.lines().count(), 2, "{text}");
    }

    /// A file write that blocks until the test releases it.
    #[derive(Clone, Default)]
    struct Stalled(Arc<(Mutex<StalledState>, std::sync::Condvar)>);

    /// Whether the test released the file, and what reached it.
    type StalledState = (bool, Vec<u8>);

    impl Stalled {
        fn release(&self) {
            self.0.0.lock().expect("state").0 = true;
            self.0.1.notify_all();
        }
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.0.lock().expect("state").1).into_owned()
        }
    }

    impl Write for Stalled {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let (state, released) = &*self.0;
            let mut state = state.lock().expect("state");
            let begun = std::time::Instant::now();
            while !state.0 && begun.elapsed() < Duration::from_secs(20) {
                state = released
                    .wait_timeout(state, Duration::from_millis(50))
                    .expect("state")
                    .0;
            }
            state.1.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    // S18: a stalled file never holds up the thread that logs, the lines
    // keep their order, the queue is bounded, and so is the final flush.

    #[test]
    fn a_stalled_file_never_holds_up_the_thread_that_logs() {
        let out = Stalled::default();
        let dispatch = dispatch_over(Box::new(out.clone()), DEFAULT_LEVEL, MAX_LOG_BYTES);
        let begun = std::time::Instant::now();
        logged(&dispatch, || {
            tracing::warn!("first, held by the stalled file");
            tracing::warn!("second, queued behind it");
        });
        let took = begun.elapsed();
        let flush_begun = std::time::Instant::now();
        let flushed = flush_within(Duration::from_millis(200));
        let flush_took = flush_begun.elapsed();
        out.release();
        assert!(took < Duration::from_millis(500), "logging waited {took:?}");
        assert!(!flushed, "a stalled file is not flushed");
        assert!(
            flush_took < Duration::from_secs(2),
            "the flush is bounded: {flush_took:?}"
        );
        assert!(flush_within(Duration::from_secs(10)));
        let text = out.text();
        let first = text.find("first, held").expect("first");
        let second = text.find("second, queued").expect("second");
        assert!(first < second, "in order: {text}");
    }

    #[test]
    fn past_its_bound_the_queue_drops_lines_and_says_how_many() {
        let out = Stalled::default();
        let dispatch = dispatch_over(Box::new(out.clone()), DEFAULT_LEVEL, u64::MAX);
        // Words, so the scrub leaves them whole: about 320 KiB a line.
        let big = "a b ".repeat(80 * 1024);
        logged(&dispatch, || {
            tracing::warn!("held");
            // Let the writer take the first line, then stall on it.
            std::thread::sleep(Duration::from_millis(100));
            for n in 0..5 {
                tracing::warn!(n, big = %big, "queued");
            }
            tracing::warn!("after the drops");
        });
        out.release();
        assert!(flush_within(Duration::from_secs(10)));
        let text = out.text();
        let queued = text.matches(" queued ").count();
        assert!(
            (1..5).contains(&queued),
            "some dropped, some kept: {queued}"
        );
        let marker = text.find(DROPPED_LINES).expect("the drop count is written");
        let after = text
            .find("after the drops")
            .expect("a later line still written");
        assert!(marker < after, "the count comes before the next line");
    }

    /// A writer thread over `out`, as `dispatch_over` starts one, with its
    /// queue at hand.
    fn queue_over(out: Box<dyn Write + Send>) -> Arc<Shared> {
        let shared = Arc::new(Shared::default());
        let writer = Arc::clone(&shared);
        let sink = Sink {
            out,
            written: 0,
            cap: u64::MAX,
            truncated: false,
        };
        std::thread::spawn(move || write_queued(&writer, sink));
        lock(&LOGS).push(Arc::downgrade(&shared));
        shared
    }

    /// V7: a lone line past the bound, with nothing else queued, is counted,
    /// and the count reaches the file within the final flush.
    #[test]
    fn a_lone_line_past_the_bound_is_counted_in_the_file_within_the_final_flush() {
        let temp = Temp::new("solo");
        let log = DeviceLog::open(&temp.0, DEFAULT_LEVEL).expect("open");
        let big = "a b ".repeat(262_145);
        logged(&log.dispatch, || tracing::warn!("{big}"));
        // Bounded generously: another test's stalled log may hold the
        // process-wide flush; the final flush's own bound is tested apart.
        assert!(
            flush_within(Duration::from_secs(10)),
            "the count is covered by the flush"
        );
        let text = std::fs::read_to_string(path_of(&log)).expect("log");
        assert!(
            text.contains(&format!("omnifrons: 1 {DROPPED_LINES}")),
            "{text}"
        );
    }

    /// The count says exactly how many lines were dropped.
    #[test]
    fn the_drop_count_is_exact() {
        let out = Stalled::default();
        let queue = queue_over(Box::new(out.clone()));
        queue.push(b"held\n".to_vec());
        std::thread::sleep(Duration::from_millis(100));
        for _ in 0..3 {
            queue.push(vec![b'x'; MAX_PENDING_BYTES + 1]);
        }
        out.release();
        assert!(flush_within(Duration::from_secs(10)));
        let text = out.text();
        assert!(
            text.contains(&format!("omnifrons: 3 {DROPPED_LINES}")),
            "{text}"
        );
    }

    /// The bound is 1 MiB: a line exactly that long is kept when nothing
    /// else waits, one byte longer is dropped.
    #[test]
    fn a_line_exactly_as_long_as_the_bound_is_kept() {
        const MIB: usize = 1024 * 1024;
        let out = Stalled::default();
        out.release();
        let queue = queue_over(Box::new(out.clone()));
        queue.push(vec![b'y'; MIB]);
        assert!(flush_within(Duration::from_secs(10)));
        assert_eq!(out.text().len(), MIB, "kept whole");
        queue.push(vec![b'z'; MIB + 1]);
        assert!(flush_within(Duration::from_secs(10)));
        let text = out.text();
        assert!(!text.contains('z'), "one byte past the bound is dropped");
        assert!(text.contains(&format!("omnifrons: 1 {DROPPED_LINES}")));
    }

    /// A pending drop count holds the flush until it is written.
    #[test]
    fn a_pending_drop_count_holds_the_flush_until_written() {
        let out = Stalled::default();
        let queue = queue_over(Box::new(out.clone()));
        queue.push(vec![b'x'; MAX_PENDING_BYTES + 1]);
        // This queue's own flush: another test's stalled log never counts.
        let flushed_while_stalled =
            queue.flush_until(std::time::Instant::now() + Duration::from_millis(200));
        out.release();
        assert!(!flushed_while_stalled, "the count was still owed");
        assert!(queue.flush_until(std::time::Instant::now() + Duration::from_secs(10)));
        assert!(
            out.text()
                .contains(&format!("omnifrons: 1 {DROPPED_LINES}"))
        );
    }

    /// The final flush gives a stalled file at most about half a second.
    #[test]
    fn the_final_flush_ends_within_its_bound_on_a_stalled_file() {
        let out = Stalled::default();
        let queue = queue_over(Box::new(out.clone()));
        queue.push(b"held\n".to_vec());
        let begun = std::time::Instant::now();
        let flushed = flush_within(FINAL_FLUSH);
        let took = begun.elapsed();
        out.release();
        assert!(!flushed);
        assert!(took < Duration::from_secs(1), "took {took:?}");
    }

    /// Lines taken together by the writer are written in the order queued.
    #[test]
    fn lines_taken_together_keep_their_order() {
        let out = Stalled::default();
        let queue = queue_over(Box::new(out.clone()));
        queue.push(b"first\n".to_vec());
        std::thread::sleep(Duration::from_millis(100));
        for line in ["second\n", "third\n", "fourth\n"] {
            queue.push(line.as_bytes().to_vec());
        }
        out.release();
        assert!(flush_within(Duration::from_secs(10)));
        assert_eq!(out.text(), "first\nsecond\nthird\nfourth\n");
    }

    /// A drop count settles only its own debt to the flush: a line queued
    /// after it is still waited for.
    #[test]
    fn a_drop_count_settles_only_its_own_debt() {
        let out = Stalled::default();
        out.release();
        let queue = queue_over(Box::new(out.clone()));
        std::thread::sleep(Duration::from_millis(100));
        queue.push(vec![0; MAX_PENDING_BYTES + 1]);
        assert!(
            queue.flush_until(std::time::Instant::now() + Duration::from_secs(10)),
            "the idle writer was woken and wrote the count"
        );
        out.0.0.lock().expect("state").0 = false;
        queue.push(b"must wait".to_vec());
        let flushed = queue.flush_until(std::time::Instant::now() + Duration::from_millis(100));
        out.release();
        assert!(!flushed, "an earlier drop paid for a later line");
    }
}
