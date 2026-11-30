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
//! timestamp, level, target, message and fields, no ANSI colours). Every
//! line passes through [`scrub_secrets`] before it is written, so a value
//! that looks like a credential is replaced by `<redacted>`, as in a
//! checkpoint. The scrub is a heuristic (RSP-001 D6): it cannot prove a
//! line holds no secret.
//!
//! # Level
//!
//! [`LEVEL_VAR`] (`OMNIFRONS_LOG`) names the most verbose level written:
//! `error`, `warn`, `info`, `debug` or `trace`, exactly. Unset, or any other
//! value, means [`DEFAULT_LEVEL`] (`warn`).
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
//! Each line is written straight to the file, with no buffer for a crash to
//! lose, so the panic hook's report (`crate::install_panic_hook`) is on disk
//! before the panic unwinds. A log that cannot be created leaves the app
//! running without one ([`install`] returns the reason), and a failed write
//! or delete is dropped: logging never stops the app.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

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
    /// [`retention_order`]: a log dated after this launch (written while the
    /// clock ran ahead, before it was set back) counts as older than every
    /// log at or before it, so a lasting rewind prunes those first instead
    /// of every launch made after it. This launch's file is never counted or
    /// deleted, even when a clock set back makes its name the oldest, and a
    /// name the module never writes is left alone.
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

/// The order prune deletes in, oldest first: a log dated after `launched`
/// (this launch's seconds and nanoseconds) before every log at or before
/// it, and either group by the numbers of its name.
fn retention_order(key: (u64, u64, u64), launched: Option<(u64, u64)>) -> (bool, (u64, u64, u64)) {
    let at_or_before = launched.is_none_or(|launched| (key.0, key.1) <= launched);
    (at_or_before, key)
}

/// The numbers of a log file name `omnifrons-<seconds>-<nanoseconds>-<pid>.log`,
/// or `None` for any name the module does not write.
fn order_key(file_name: &str) -> Option<(u64, u64, u64)> {
    let stem = file_name
        .strip_prefix(NAME_PREFIX)?
        .strip_suffix(NAME_SUFFIX)?;
    let mut parts = stem.split('-');
    let key = (
        written_number(parts.next()?)?,
        written_number(parts.next()?)?,
        written_number(parts.next()?)?,
    );
    parts.next().is_none().then_some(key)
}

/// `text` as a number only when it is spelled as the module writes one:
/// ASCII digits, no sign, no leading zero unless the value is `0`.
fn written_number(text: &str) -> Option<u64> {
    let canonical = !text.is_empty()
        && text.bytes().all(|byte| byte.is_ascii_digit())
        && (text == "0" || !text.starts_with('0'));
    canonical.then(|| text.parse().ok()).flatten()
}

/// The dispatcher that formats events up to `level` and writes each
/// scrubbed line to `out`, within `cap` bytes.
fn dispatch_over(out: Box<dyn Write + Send>, level: LevelFilter, cap: u64) -> tracing::Dispatch {
    let writer = LineWriter {
        sink: Mutex::new(Sink {
            out,
            written: 0,
            cap,
            truncated: false,
        }),
    };
    tracing::Dispatch::new(
        tracing_subscriber::fmt()
            .with_max_level(level)
            .with_ansi(false)
            .with_writer(writer)
            .finish(),
    )
}

/// The file and how much of the cap it used.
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

/// The `fmt` layer's writer: one [`EventLine`] per event.
struct LineWriter {
    sink: Mutex<Sink>,
}

impl<'a> MakeWriter<'a> for LineWriter {
    type Writer = EventLine<'a>;

    fn make_writer(&'a self) -> Self::Writer {
        EventLine {
            sink: &self.sink,
            bytes: Vec::new(),
        }
    }
}

/// One event's formatted text, scrubbed and written as a whole when the
/// layer drops it, so a secret is never split across two writes.
struct EventLine<'a> {
    sink: &'a Mutex<Sink>,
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
        // Scrubbed before the lock is taken: nothing that can panic runs
        // under it, so the panic hook's own line never waits on it.
        let line = scrub_secrets(&String::from_utf8_lossy(&self.bytes));
        self.sink
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .commit(line.as_bytes());
    }
}

/// Open this launch's log under `base` at the level [`LEVEL_VAR`] names,
/// install it as the process's `tracing` subscriber, then prune older logs
/// (after the install, so a failed delete is logged into it).
///
/// # Errors
///
/// Returns why the log is off: the directory or the file could not be
/// created, or another subscriber was installed first (the empty file is
/// then left for a later launch to prune). The caller goes on without a
/// log.
pub fn install(base: &Path) -> Result<(), DeviceLogError> {
    let level = level_from(std::env::var(LEVEL_VAR).ok().as_deref());
    let log = DeviceLog::open(base, level)?;
    tracing::dispatcher::set_global_default(log.dispatch.clone())
        .map_err(|_| DeviceLogError::AlreadyInstalled)?;
    log.prune();
    Ok(())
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

    fn text_of(log: &DeviceLog) -> String {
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
            // Written through, not buffered: the line is in the file while
            // the log is still open, as a panic's line must be.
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
        // sixteen logs written while it ran ahead.
        std::fs::write(dir.join("omnifrons-49-0-1.log"), b"").expect("previous launch");
        for seconds in 100..116 {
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
        for pruned in ["omnifrons-100-0-1.log", "omnifrons-101-0-1.log"] {
            assert!(
                !names.iter().any(|name| name == pruned),
                "{pruned} goes first: {names:?}"
            );
        }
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
        for secs in 10..30 {
            std::fs::write(dir.join(format!("omnifrons-{secs}-0-1.log")), b"").expect("seed");
        }
        // A clock set back: this launch's name sorts before every seeded
        // one, which are now dated after it and so go first.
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
        assert!(!dir.join("omnifrons-15-0-1.log").exists());
        assert!(dir.join("omnifrons-16-0-1.log").exists());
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
}
