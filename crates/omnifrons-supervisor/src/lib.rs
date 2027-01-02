//! Rust process supervisor: implements `omnifrons_app::ProcessSupervisor`
//! over `tokio::process`, with Unix process-group termination and Windows
//! Job Object containment.
//!
//! Containment is platform-specific and "must be proven in the planned
//! desktop verification plan" (docs/adr/0002-desktop-technology-stack.md §
//! Process supervision). On Unix this crate spawns each child in its own
//! process group and terminates the whole group (SIGTERM, then SIGKILL
//! after the deadline). On Windows it spawns each child into its own Job
//! Object (`KILL_ON_JOB_CLOSE`, no breakaway) and `stop` terminates the
//! whole job, reporting [`ProcessTerminalState::Killed`] only once the child
//! is reaped and the job is empty, and
//! [`ProcessTerminalState::OrphanRiskUncertain`] when that is not confirmed
//! by the deadline rather than a false "cleanly stopped"
//! (docs/target-architecture.md § Required failure states). That the
//! containment holds on a real Windows host is evidence the Windows CI job
//! provides (VP-001 VP-S5), not something this crate asserts by itself.

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use omnifrons_app::harness_adapter::{EnvPlan, LaunchPlan, TransportClass};
use omnifrons_app::{
    HarnessRequest, ProcessId, ProcessOutput, ProcessSpec, ProcessStatus, ProcessSupervisor,
    ProcessTerminalState, StdinPlan, SupervisorError, is_secret_shaped,
};
use omnifrons_domain::terminal_input::TerminalInput;
use std::time::Duration;
use tokio::io::AsyncWriteExt as _;
use tokio::process::{Child, Command};
use tokio::runtime::Runtime;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

pub mod demo;
/// The `/proc`-backed descendant census `stop` uses to prove, on Linux,
/// that a stopped child left nothing running behind it.
#[cfg(target_os = "linux")]
mod descendants;
/// Windows Job Object containment: the only `unsafe` code of the Windows
/// build, every call isolated behind the safe [`job::Job`] type and
/// documented in `job.rs`. The workspace denies `unsafe_code`; this module
/// is the one explicit exception on Windows, like `pty.rs` on unix.
#[cfg(windows)]
#[allow(unsafe_code)]
mod job;
mod lock_recovery;
mod output_capture;
#[cfg(unix)]
mod pty;

use output_capture::{OutputTable, ReaderHandles};

// The process-wide spawn lock, owned by `omnifrons-app` (see its doc): it
// keeps every `fork` this crate makes (`finish_spawn`) apart from every
// moment it holds a descriptor that is not yet close-on-exec
// (`pty::open_pair`, the sealed memfd), and the Git adapter's spawns take
// it too. A `static`, not an `Inner` field: two supervisors in one process
// race like two handles of one.
use omnifrons_app::spawn_lock::SPAWN_LOCK;

/// Acquires [`SPAWN_LOCK`]: for one fork, or one not-yet-close-on-exec step.
pub(crate) fn spawn_lock() -> MutexGuard<'static, ()> {
    lock_recovery::lock(&SPAWN_LOCK, "spawn_lock")
}

/// The name a log line gives the program `program`: the text after its last
/// path separator (`claude` for `/home/<user>/.local/bin/claude`), so a log
/// never carries the directory, which names the user's home. A bare program
/// name is returned as it is.
fn program_log_name(program: &str) -> &str {
    program
        .rsplit(std::path::is_separator)
        .next()
        .unwrap_or(program)
}

/// How a child's standard streams are wired -- the one choice
/// [`TokioProcessSupervisor::finish_spawn`] branches on, after the shared
/// launch policy (environment allowlist, running cap, `kill_on_drop`,
/// bookkeeping) has been applied identically to both.
enum StdioPlan {
    /// Piped stdout/stderr (one reader task each) and stdin per the plan:
    /// the demo harness, the plain `ProcessSpec` path, and every
    /// `TransportClass::StructuredStreamingCli` launch.
    Pipes(StdinPlan),
    /// One pseudo-terminal as stdin, stdout, and stderr, read by one task
    /// on its master side (`docs/spike-log.md` § Slice 4). Unix only in
    /// this slice.
    #[cfg(unix)]
    Pty(pty::PtyPair),
}

/// What [`TokioProcessSupervisor::finish_spawn`] prepared on `command`
/// before spawning, so the reader and prompt tasks can be attached after.
enum Wiring {
    Pipes,
    #[cfg(unix)]
    Pty(pty::Master),
}

impl Wiring {
    /// How many reader tasks this wiring spawns -- what gates the final
    /// `State` frame (`output_capture::new_channel`).
    const fn reader_count(&self) -> u8 {
        match self {
            Self::Pipes => 2,
            #[cfg(unix)]
            Self::Pty(_) => 1,
        }
    }
}

/// Turn a `LaunchPlan`'s transport into the stdio wiring plus the prompt
/// bytes to deliver: over stdin (only under `StdinPlan::PipePromptThenClose`)
/// for the structured transport, or typed into the terminal for the PTY
/// transport. This is where a pseudo-terminal is actually opened, so
/// [`TokioProcessSupervisor::spawn_approved`] runs its running-cap check
/// before calling it. On a platform without the PTY path a `Pty` plan is
/// refused here too (keeping this total), though `spawn_approved` has
/// already refused it before consulting the cap.
fn plan_stdio(plan: &LaunchPlan) -> Result<(StdioPlan, Option<Vec<u8>>), SupervisorError> {
    let prompt_bytes = plan
        .prompt
        .as_ref()
        .map(|prompt| prompt.as_str().as_bytes().to_vec());
    match plan.transport {
        TransportClass::StructuredStreamingCli => {
            let prompt = match plan.stdin {
                StdinPlan::PipePromptThenClose => prompt_bytes,
                StdinPlan::Null => None,
            };
            Ok((StdioPlan::Pipes(plan.stdin), prompt))
        }
        TransportClass::Pty => {
            #[cfg(unix)]
            {
                Ok((StdioPlan::Pty(pty::open_pair()?), prompt_bytes))
            }
            #[cfg(not(unix))]
            {
                Err(SupervisorError::PtyUnsupported)
            }
        }
    }
}

/// Apply `env` to `command`: inherit everything, or clear and set only the
/// allowlisted keys -- re-validating every one of them against
/// [`is_secret_shaped`] immediately before it would be set on a real
/// child, regardless of what the caller's own `EnvPlan` claims. The one
/// place in this crate that ever sets an environment variable on a child.
///
/// A key the plan itself assigned (`EnvPlan::assign`; spike slice 5's
/// `OMNIFRONS_OUTPUT_DIR`, HAP-001 D4) is set from that assignment and
/// never resolved from this process's environment, so a value of the same
/// name in the parent can never reach the child; every other allowlisted
/// key is resolved from the parent at spawn time, as before.
fn apply_env(command: &mut Command, env: &EnvPlan) {
    match env {
        EnvPlan::Inherit => {}
        EnvPlan::Allowlist(_) => {
            command.env_clear();
            for key in env.allowed_keys() {
                if is_secret_shaped(key) {
                    tracing::warn!(
                        key,
                        "refusing to set a secret-shaped environment variable on a spawned \
                         child, even though it was allowlisted"
                    );
                    continue;
                }
                if let Some(assignment) = env.assignment_for(key) {
                    command.env(key, &assignment.value);
                    continue;
                }
                if let Ok(value) = std::env::var(key) {
                    command.env(key, value);
                }
            }
        }
    }
}

/// Wire `command`'s standard streams and process grouping per `stdio`,
/// returning what [`TokioProcessSupervisor::attach_output`] needs after
/// the spawn. The one place in this crate that ever configures a child's
/// standard streams.
///
/// On a platform without the PTY path, `StdioPlan` has one `Copy`-able
/// variant and this function has no error case, so the by-value parameter
/// and the `Result` are only needed on unix -- the allows are scoped to
/// exactly that, rather than restructuring the shared signature per
/// platform.
#[cfg_attr(
    not(unix),
    allow(clippy::needless_pass_by_value, clippy::unnecessary_wraps)
)]
fn configure_stdio(command: &mut Command, stdio: StdioPlan) -> Result<Wiring, SupervisorError> {
    match stdio {
        StdioPlan::Pipes(stdin_plan) => {
            command.stdin(match stdin_plan {
                StdinPlan::Null => std::process::Stdio::null(),
                StdinPlan::PipePromptThenClose => std::process::Stdio::piped(),
            });
            // Piped, not inherited: output capture is what drains these,
            // one reader task per stream, so the child never blocks
            // writing into a full, undrained OS pipe buffer.
            command.stdout(std::process::Stdio::piped());
            command.stderr(std::process::Stdio::piped());
            #[cfg(unix)]
            {
                // Group the child under its own process group so a later
                // stop can signal the whole group, not just the direct
                // child (docs/adr/0002 § Process supervision). Stable since
                // Rust 1.64 (`std::os::unix::process::CommandExt::process_group`,
                // re-exposed by `tokio::process::Command`). Not on the PTY
                // path: `setsid` there makes the child a session and group
                // leader by itself (`pty::install_controlling_terminal`).
                command.process_group(0);
            }
            Ok(Wiring::Pipes)
        }
        #[cfg(unix)]
        StdioPlan::Pty(pair) => Ok(Wiring::Pty(pty::prepare_child(command, pair)?)),
    }
}

/// The maximum number of concurrently `Running` children one supervisor
/// tracks at once. `spawn`/`spawn_harness` refuse a request beyond this cap
/// with [`SupervisorError::TooManyProcesses`], rather than growing
/// `Inner::children` (and the OS resources a real spawn would consume)
/// without bound.
const MAX_RUNNING_CHILDREN: usize = 16;

/// The maximum number of `Terminal` entries retained once evicted from the
/// running cap above. Past this, the oldest entry by termination order
/// (`Inner::terminal_order`) is evicted from `Inner::children` outright: a
/// later `stop`/`observe` on an evicted id then reports
/// `SupervisorError::UnknownProcess`/`None`, exactly as it would for an id
/// this supervisor never spawned. This never re-signals a pid the OS may
/// have since recycled -- an evicted entry was, by construction, already
/// confirmed reaped (`Tracked::Terminal`) before it was ever eligible for
/// eviction.
const MAX_RETAINED_TERMINAL_CHILDREN: usize = 256;

/// Record that `id` just transitioned to `Tracked::Terminal` (the caller
/// has already made that assignment in `children`), and evict the oldest
/// retained terminal entry if [`MAX_RETAINED_TERMINAL_CHILDREN`] is now
/// exceeded.
///
/// Called with `children`'s own lock already released by the caller: this
/// briefly re-acquires it only to remove the evicted entry, never while
/// still holding it from the transition itself, so it composes safely with
/// call sites that already had `children` locked a moment before (both
/// `TokioProcessSupervisor::observe` and `unix::poll_until_reaped` drop
/// their guard first).
fn record_terminal_order(
    children: &Mutex<HashMap<ProcessId, Tracked>>,
    terminal_order: &Mutex<VecDeque<ProcessId>>,
    id: ProcessId,
) {
    let mut order = lock_recovery::lock(terminal_order, "terminal_order");
    order.push_back(id);
    if order.len() > MAX_RETAINED_TERMINAL_CHILDREN
        && let Some(evicted) = order.pop_front()
    {
        // Only a `Terminal` entry is ever evicted. `ProcessId` is the OS
        // pid, so a retired run's id can come back as a live run's
        // ([`insert_spawned`] purges the stale record, and this check is
        // what keeps a record that slipped through from removing the live
        // run, whose dropped child would orphan its descendants).
        let mut children = lock_recovery::lock(children, "children");
        if matches!(children.get(&evicted), Some(Tracked::Terminal(_))) {
            children.remove(&evicted);
        }
    }
}

/// Insert the freshly spawned `tracked` entry under `id`, first purging
/// `id` from `terminal_order`: a retained `Terminal` entry of an earlier
/// run with the same pid is replaced here, and its record must not stay to
/// evict this run later. Takes `terminal_order` and then `children`, the
/// documented order, holding the first across the insert so no eviction
/// can run between the purge and the insert. `finish_spawn` registers
/// through [`TokioProcessSupervisor::register_or_refuse`], the same steps
/// with its shutdown check; this one seeds entries for tests.
#[cfg(all(test, unix))]
fn insert_spawned(
    children: &Mutex<HashMap<ProcessId, Tracked>>,
    terminal_order: &Mutex<VecDeque<ProcessId>>,
    id: ProcessId,
    tracked: Tracked,
) {
    let mut order = lock_recovery::lock(terminal_order, "terminal_order");
    order.retain(|queued| *queued != id);
    lock_recovery::lock(children, "children").insert(id, tracked);
}

/// How often the idle-phase reaper retakes its descendant census: a procfs
/// walk is far costlier than a `try_wait`, and a child that has been
/// running for over a minute changes slowly.
const CENSUS_IDLE_REFRESH: Duration = Duration::from_secs(30);

/// The most `(pid, starttime)` sightings one self-exit census keeps
/// (`descendants::Census::refresh`). Every refresh forgets the sightings
/// that are no longer alive, so this bounds the descendants alive at the
/// same time -- far above what any real agent keeps at once -- not how many
/// the child ever ran.
const CENSUS_SIGHTINGS_BOUND: usize = 4096;

/// The cadence at which the self-exit reaper asks `try_wait`, from spawn.
///
/// While the child's output is open it asks every `slow_poll` until
/// `slow_window` has passed since spawn, then every `idle_poll`; the last
/// reader's end wakes it at once. A child that closes its output is
/// normally about to exit, so from then on the run ends promptly:
/// `fast_poll` for the first `fast_window`, then `slow_poll` until
/// `slow_window` has passed. Past that the reaper logs once that the child
/// is still running and keeps asking every `idle_poll`, with no end: a
/// child that exits later still gets its `State` frame, at the price of one
/// cheap `try_wait` per `idle_poll` per such child.
#[derive(Clone, Copy)]
struct ReapPacing {
    fast_poll: Duration,
    fast_window: Duration,
    slow_poll: Duration,
    slow_window: Duration,
    idle_poll: Duration,
    /// How often the descendant census is retaken while less than
    /// `slow_window` has passed since spawn, or since the output closed.
    census_refresh: Duration,
    /// How often it is retaken after that.
    census_idle_refresh: Duration,
    /// The most sightings the census keeps ([`CENSUS_SIGHTINGS_BOUND`]).
    census_bound: usize,
    /// How long, after the reaper notices the child's exit, its
    /// readers may keep the run open: a descendant that inherited the
    /// output holds it past the exit, and past this grace the run ends
    /// without it (`output_capture`'s own doc comment). The exit is noticed
    /// at the next poll, which while the output is open comes within
    /// `slow_poll` (250 ms) in the child's first minute and within
    /// `idle_poll` (2 s) after it, and on Linux a census walk still in
    /// flight at the exit is awaited first, for at most
    /// `IN_FLIGHT_REFRESH_WAIT` (1 s), so with the defaults the run ends at
    /// most about 5 s after the exit (measured: 2.07 s for a young child,
    /// 2.81 s for one older than a minute, with no walk stuck). Shorter than
    /// `settle_wait`, which
    /// bounds the whole settle this grace is part of.
    exit_grace: Duration,
    /// How long `observe` keeps deferring to a claimed reaper that has not
    /// polled: three times the slowest poll (2 s idle), so a healthy reaper
    /// delayed by runtime load is not mistaken for a stalled one.
    stall_grace: Duration,
    /// How long `stop` waits for a settling child's verdict, and how long
    /// `observe` defers to it before taking the settle over. The sweep
    /// itself is bounded at two signal rounds of about 300 ms each, so this
    /// is only a backstop against a stuck blocking pool.
    settle_wait: Duration,
    /// How long a census refresh still in flight at the child's exit is
    /// waited for, by the self-exit reaper and by `stop` alike
    /// ([`IN_FLIGHT_REFRESH_WAIT`] by default). Past it the walk is not
    /// folded, and the child's end is reported as orphan-risk/uncertain:
    /// that walk may be the only one that sighted a descendant that left
    /// the process group.
    in_flight_wait: Duration,
}

impl ReapPacing {
    const DEFAULT: Self = Self {
        fast_poll: Duration::from_millis(10),
        fast_window: Duration::from_secs(3),
        slow_poll: Duration::from_millis(250),
        slow_window: Duration::from_secs(60),
        idle_poll: Duration::from_secs(2),
        census_refresh: Duration::from_millis(250),
        census_idle_refresh: CENSUS_IDLE_REFRESH,
        census_bound: CENSUS_SIGHTINGS_BOUND,
        exit_grace: Duration::from_secs(2),
        stall_grace: Duration::from_secs(6),
        settle_wait: Duration::from_secs(5),
        in_flight_wait: IN_FLIGHT_REFRESH_WAIT,
    };

    /// The poll interval `elapsed` after the output closed.
    fn interval(&self, elapsed: Duration) -> Duration {
        if elapsed < self.fast_window {
            self.fast_poll
        } else if elapsed < self.slow_window {
            self.slow_poll
        } else {
            self.idle_poll
        }
    }

    /// The poll interval `elapsed` after spawn, while the output is open.
    fn open_interval(&self, elapsed: Duration) -> Duration {
        if elapsed < self.slow_window {
            self.slow_poll
        } else {
            self.idle_poll
        }
    }

    /// The census interval `elapsed` into the current phase.
    fn census_interval(&self, elapsed: Duration) -> Duration {
        if elapsed < self.slow_window {
            self.census_refresh
        } else {
            self.census_idle_refresh
        }
    }
}

/// Ends a run whose child exited on its own, with no operator action.
///
/// `output_capture::try_finalize` sends the final `State` frame only once
/// the reap is confirmed. One reaper per child starts at spawn
/// ([`Self::run`], spawned by `finish_spawn`): it polls for the child's exit
/// through the same children table and evicts the entry exactly as
/// `observe` does, independently of whether the child's output has closed,
/// and takes the descendant census while the child lives
/// (`crate::descendants` states its interval and blind spot). It reads the
/// exit without reaping (`waitid` with `WNOWAIT`), reads the child's group
/// while the zombie still holds its id, and only then reaps
/// ([`reap_after_exit_census`], shared with `observe`). Once the child is
/// reaped its readers get
/// [`ReapPacing::exit_grace`] to finish; then the verdict is settled
/// without signalling anything ([`self_exit_verdict`]): leftover
/// descendants report `OrphanRiskUncertain` rather than a clean exit, a
/// recorded one that left the process group is named in a diagnostic, and a
/// reader that outlasted the grace -- a descendant holding the output open
/// -- is abandoned so the run still ends. Until the verdict is recorded the
/// id is in `Inner::settling`: `observe` reports the child as running and
/// `stop` waits, so the output is finalized only with the settled verdict.
///
/// It polls without an end (see [`ReapPacing`]) and stops once the child
/// is reaped by anyone or the channel is finalized; when `stop` (or
/// `observe` taking over) reaped it, the reaper still gives the readers the
/// same grace before ending the run with the state that reap recorded. It
/// holds the tables, never `Inner`, and never holds a lock across an await.
struct SelfExitReaper {
    children: Arc<Mutex<HashMap<ProcessId, Tracked>>>,
    terminal_order: Arc<Mutex<VecDeque<ProcessId>>>,
    stopping: Arc<Mutex<HashSet<ProcessId>>>,
    settling: Arc<Mutex<HashMap<ProcessId, std::time::Instant>>>,
    lingering: LingeringGroups,
    exit_members: LingeringGroups,
    pacing: ReapPacing,
    outputs: OutputTable,
    /// Notified by the child's last reader to finish.
    readers_done: Arc<tokio::sync::Notify>,
    id: ProcessId,
    /// The child's start time, read by `finish_spawn` right after spawn.
    started: ChildStart,
    /// The supervisor's shared `/proc` walks ([`SharedWalks`]).
    walks: Arc<SharedWalks>,
    /// The claim `finish_spawn` took for this reaper, if it got one.
    claim: Option<output_capture::ClaimToken>,
    /// Where this reaper shares its census with `stop`
    /// ([`RecordedCensus`]): the same slot the child's entry holds.
    recorded: RecordedCensus,
}

/// A recorded member of a self-exited child's process group -- always a
/// descendant the census sighted while the child lived, or a member read
/// while the exited child was still an unreaped zombie (which holds the
/// pid that is also the group's id, so that id cannot have been reused);
/// never a process first seen after the reap: what lets a later Stop prove
/// the group is still the original one before signalling it
/// (`descendants::member_still_in_group`). Nothing can be proven without
/// `/proc`, so elsewhere none is ever recorded.
#[cfg(target_os = "linux")]
type GroupMember = descendants::Identity;
#[cfg(not(target_os = "linux"))]
type GroupMember = ();

/// The live members of each self-exited child's process group whose
/// descendant held its output past the exit grace, recorded when its
/// verdict was; see [`Inner::lingering`].
type LingeringGroups = Arc<Mutex<HashMap<ProcessId, Vec<GroupMember>>>>;

/// The ids whose stop reaped the child and has not yet ended, with how far
/// its sweep is; see [`Inner::sweeping`].
type SweepingSet = Mutex<HashMap<ProcessId, SweepPhase>>;

/// The census each in-flight `stop` of an id took before it signalled, keyed
/// by a per-stop token, with whether its census walk was left unfinished, so
/// the stop that sweeps covers every concurrent stop's sightings (#337). A stop removes its own entry when it ends
/// (`unix::Contribution`), so nothing outlives the stops that made it. Taken
/// alone, never nested in another lock.
#[cfg(unix)]
type CensusShare = Mutex<HashMap<ProcessId, Vec<(u64, Census, bool)>>>;

/// How far the stop that reaped a child has got.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(
    not(unix),
    allow(dead_code, reason = "only `unix::record_settled_state` records")
)]
enum SweepPhase {
    /// Sweeping: the entry carries only the reap-derived state, and
    /// `observe` reports the child as running.
    Sweeping,
    /// The settled state is in the entry (and about to go out as the `State`
    /// frame); the stop that reaped has not ended yet. Set by
    /// `unix::record_settled_state` in the `children` critical section that
    /// writes the state, so a stop that waited for the sweep never takes a
    /// mark ended by an unwind for it.
    Recorded,
}

/// The diagnostic delivered just before the `State` frame of a run whose
/// readers outlasted the exit grace.
const LINGERING_NOTE: &str = "the child exited, but a descendant still holds its output open: \
                              the run ends here and later output is discarded";

/// At most this many escaped descendants are named one by one; the rest
/// are counted in one more line.
#[cfg(target_os = "linux")]
const MAX_NAMED_ESCAPES: usize = 8;

/// The diagnostic lines naming recorded descendants that left the child's
/// process group and outlived it, by pid and command name (never a path).
///
/// A process sets its own `comm`, so the name is printed with its control
/// characters (C0, DEL and C1) stripped: the note travels on the child's
/// own text channel, and must not carry terminal escapes or break into a
/// second line while it reads as written by the supervisor (#197, R1-001).
#[cfg(target_os = "linux")]
fn escape_notes(escaped: &[(nix::unistd::Pid, String)]) -> Vec<String> {
    let mut notes: Vec<String> = escaped
        .iter()
        .take(MAX_NAMED_ESCAPES)
        .map(|(pid, comm)| {
            let comm: String = comm.chars().filter(|c| !c.is_control()).collect();
            format!(
                "descendant {} ({comm}) left the run's process group and is still running",
                pid.as_raw()
            )
        })
        .collect();
    if escaped.len() > MAX_NAMED_ESCAPES {
        notes.push(format!(
            "and {} more descendants left the run's process group and are still running",
            escaped.len() - MAX_NAMED_ESCAPES
        ));
    }
    notes
}

/// What the self-exit reaper settled for a child it reaped.
struct SelfExitVerdict {
    state: ProcessTerminalState,
    /// Diagnostic texts delivered just before the `State` frame.
    notes: Vec<String>,
    /// The group's live members that the census sighted while the child
    /// lived or that were read while it was an unreaped zombie, recorded
    /// only when a reader outlasted the grace: what lets Stop still signal
    /// that group. Never a process first seen after the reap
    /// (`descendants::Leftovers::members`).
    members: Vec<GroupMember>,
    /// Whether a reader outlasted the grace and the run ends without it.
    abandon_readers: bool,
}

impl SelfExitVerdict {
    /// The verdict when the settle itself could not run.
    fn unproven(lingering: bool) -> Self {
        Self {
            state: ProcessTerminalState::OrphanRiskUncertain,
            notes: lingering
                .then(|| LINGERING_NOTE.to_string())
                .into_iter()
                .collect(),
            members: Vec::new(),
            abandon_readers: lingering,
        }
    }
}

/// Settle a reaped self-exited child's verdict from its census, signalling
/// nothing: the reap-derived state stands only when no recorded descendant
/// is still running and the process group is empty, and never when a
/// reader outlasted the exit grace (`lingering`), since something then
/// still holds the output open, and never when a census walk still in flight
/// at the exit was dropped (`walk_dropped`): that walk may be the only one
/// that sighted a descendant that left the group. `trusted` are the group members read while
/// the exited child was still an unreaped zombie ([`reap_after_exit_census`]).
#[cfg(target_os = "linux")]
fn self_exit_verdict(
    census: &Census,
    id: ProcessId,
    reaped: ProcessTerminalState,
    lingering: bool,
    walk_dropped: bool,
    trusted: &[GroupMember],
) -> SelfExitVerdict {
    let found = census.leftovers(pid_of(id), trusted);
    if let Some(reason) = found.unproven {
        tracing::warn!(
            pid = id.0,
            %reason,
            "a self-exited child's descendants are not proven gone; orphan-risk/uncertain"
        );
    }
    let state = if lingering || walk_dropped || found.unproven.is_some() {
        ProcessTerminalState::OrphanRiskUncertain
    } else {
        reaped
    };
    let mut notes = Vec::new();
    if lingering {
        notes.push(LINGERING_NOTE.to_string());
    }
    notes.extend(escape_notes(&found.escaped));
    SelfExitVerdict {
        state,
        notes,
        members: if lingering { found.members } else { Vec::new() },
        abandon_readers: lingering,
    }
}

/// Without `/proc` there is no census to settle from (see the `Census`
/// stub): the reap-derived state stands, unless a reader outlasted the
/// exit grace. A refresh dropped at the exit is ignored here: off Linux it
/// walks nothing, so it cannot have sighted a descendant, and an
/// unfinished no-op on a busy blocking pool must not turn a clean exit
/// uncertain.
#[cfg(not(target_os = "linux"))]
fn self_exit_verdict(
    census: &Census,
    id: ProcessId,
    reaped: ProcessTerminalState,
    lingering: bool,
    walk_dropped: bool,
    trusted: &[GroupMember],
) -> SelfExitVerdict {
    let _ = (census, id, trusted, walk_dropped);
    if lingering {
        SelfExitVerdict::unproven(lingering)
    } else {
        SelfExitVerdict {
            state: reaped,
            notes: Vec::new(),
            members: Vec::new(),
            abandon_readers: false,
        }
    }
}

/// Marks `id` as being stopped for as long as it lives (see
/// [`Inner::stopping`]). Only the stop that put the id there takes it out
/// again: a second stop of the same id (`first == false`) leaves the mark
/// to the first, so the first's sweep stays marked until it returns.
struct StoppingGuard<'a> {
    stopping: &'a Mutex<HashSet<ProcessId>>,
    id: ProcessId,
    /// Whether no other stop of `id` was in flight when this one began.
    first: bool,
}

impl<'a> StoppingGuard<'a> {
    fn new(stopping: &'a Mutex<HashSet<ProcessId>>, id: ProcessId) -> Self {
        let first = lock_recovery::lock(stopping, "stopping").insert(id);
        Self {
            stopping,
            id,
            first,
        }
    }
}

impl Drop for StoppingGuard<'_> {
    fn drop(&mut self) {
        if !self.first {
            return;
        }
        // Poison-tolerant: this runs during unwinding as readily as not.
        let mut set = lock_recovery::lock(self.stopping, "stopping");
        set.remove(&self.id);
    }
}

/// Marks `id` as swept by the `stop` that reaped it (see
/// [`Inner::sweeping`]) until dropped or cleared by
/// `unix::record_settled_state`. The stop holds it from the `children`
/// critical section that writes the reap-derived `Terminal` until it records
/// the settled state, so it ends with that stop on every path: a return, an
/// error or a panic.
///
/// A stop that ends while the mark is still `Sweeping` (it unwound in its
/// sweep, #336) never recorded a settled state, and the entry holds only
/// the reap-derived one, which the mark alone kept from `observe`. The guard
/// replaces it, in the same `children` critical section that removes the
/// mark, by `OrphanRiskUncertain`: nothing proved the descendants stopped,
/// so no `observe`, no later `stop` and no `State` frame reports the bare
/// reap as settled. A stop that waited on it and has not swept yet still
/// sweeps and records its own state over that one.
#[cfg(unix)]
struct SweepMark<'a> {
    children: &'a Mutex<HashMap<ProcessId, Tracked>>,
    sweeping: &'a SweepingSet,
    id: ProcessId,
}

#[cfg(unix)]
impl Drop for SweepMark<'_> {
    fn drop(&mut self) {
        // Poison-tolerant: this runs during unwinding as readily as not.
        // `children` then `sweeping`, the documented nesting.
        let mut children = lock_recovery::lock(self.children, "children");
        let abandoned = lock_recovery::lock(self.sweeping, "sweeping").remove(&self.id)
            == Some(SweepPhase::Sweeping);
        if abandoned && let Some(tracked @ Tracked::Terminal(_)) = children.get_mut(&self.id) {
            tracing::warn!(
                pid = self.id.0,
                "a stop ended before recording its settled state; reporting orphan-risk"
            );
            *tracked = Tracked::Terminal(ProcessTerminalState::OrphanRiskUncertain);
        }
    }
}

/// How often `stop` re-checks whether a settle is still in flight.
const SETTLE_POLL: Duration = Duration::from_millis(5);

/// Whether a self-exit verdict is still owed for `id`. Takes `children`
/// and then `settling`, the only nesting of the two, and releases both
/// before returning, so the caller can sleep between checks.
fn settle_owed(
    children: &Mutex<HashMap<ProcessId, Tracked>>,
    settling: &Mutex<HashMap<ProcessId, std::time::Instant>>,
    id: ProcessId,
) -> bool {
    let _children = lock_recovery::lock(children, "children");
    lock_recovery::lock(settling, "settling").contains_key(&id)
}

/// Whether another stop of `id` is still sweeping the child it reaped (see
/// [`Inner::sweeping`]). Takes `children` and then `sweeping`, the only
/// nesting of the two, and releases both before returning, so the caller
/// can sleep between checks.
fn sweep_owed(
    children: &Mutex<HashMap<ProcessId, Tracked>>,
    sweeping: &SweepingSet,
    id: ProcessId,
) -> bool {
    let _children = lock_recovery::lock(children, "children");
    lock_recovery::lock(sweeping, "sweeping").get(&id) == Some(&SweepPhase::Sweeping)
}

/// Gives the self-exit reaper's claim on `id` back when its task ends, on
/// every path: a return, a panic, or the runtime dropping the task at
/// shutdown. A reaper that ends without having reaped the child thus never
/// leaves `observe` deferring to it until `stall_grace`; once the run is
/// finalized the release changes nothing, because a claim is honoured only
/// while the final frame is still owed ([`output_capture::reaper_claim`]).
/// The release names its own claim's token, so once the child is reaped
/// and its pid recycled, it never clears the claim of the new child's
/// reaper under the same id.
struct ClaimRelease {
    outputs: OutputTable,
    id: ProcessId,
    token: Option<output_capture::ClaimToken>,
}

impl Drop for ClaimRelease {
    fn drop(&mut self) {
        if let Some(token) = self.token {
            output_capture::release_reap(&self.outputs, self.id, token);
        }
        #[cfg(test)]
        ENDED_REAPERS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(self.id.0);
    }
}

/// Marks `id` as settling (see [`Inner::settling`]) until dropped. Owns its
/// set, so it travels with the reaper task across the blocking sweep.
struct SettlingGuard {
    settling: Arc<Mutex<HashMap<ProcessId, std::time::Instant>>>,
    id: ProcessId,
}

impl Drop for SettlingGuard {
    fn drop(&mut self) {
        // Poison-tolerant: this runs during unwinding as readily as not.
        let mut map = lock_recovery::lock(&self.settling, "settling");
        map.remove(&self.id);
    }
}

impl SelfExitReaper {
    /// Polls for the child's exit from spawn until its run's final frame is
    /// sent. `finish_spawn` takes this reaper's claim before the child is
    /// visible to anyone, so `observe` defers to it from the first instant;
    /// [`ClaimRelease`] gives the claim back when the task ends, however it
    /// ends.
    async fn run(self) {
        let _claim = ClaimRelease {
            outputs: Arc::clone(&self.outputs),
            id: self.id,
            token: self.claim,
        };
        // When the last refresh was requested: the spawn census for now.
        let mut census_at = std::time::Instant::now();
        // Raised at the child's exit for a refresh still in flight.
        let exiting = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut census = take_census_blocking(self.id).await;
        // Each refresh shares the census it folds itself (`refresh_census`).
        record_census(&self.recorded, &census, self.pacing.census_bound);
        // No walk that started before this may be folded into `census` at
        // the exit: it may predate the census, or the child (`walk_how`).
        let mut census_from = std::time::Instant::now();
        let mut refresh: Option<JoinHandle<Census>> = None;
        // Raised once a census walk still in flight at the exit is dropped:
        // the census then lacks what only that walk may have sighted, so the
        // verdict cannot be a clean exit.
        let mut walk_dropped = false;
        // The current cadence phase began at spawn, and begins again when
        // the child's output closes.
        let mut phase_began = std::time::Instant::now();
        let mut output_closed = false;
        let mut logged_long_running = false;
        loop {
            // Adopt a finished refresh (an unfinished one is left running).
            // While one runs, `census` is unchanged: the refresh started
            // from a copy of it.
            if refresh.as_ref().is_some_and(JoinHandle::is_finished)
                && let Some(handle) = refresh.take()
            {
                census = adopt_refresh(census, handle).await;
            }
            output_capture::note_reap_poll(&self.outputs, self.id);
            #[cfg(test)]
            panic_if_reaper_registered(self.id);
            // The exit is read without reaping; once it is there, the group
            // is read on the blocking pool while the zombie still holds its
            // id, and only then is the child reaped (`try_reap`).
            let exit = match peek_exit(self.id) {
                ExitCensus::Exited(_) => {
                    let (adopted, exit, dropped) =
                        self.at_exit(census, refresh.take(), &exiting).await;
                    census = adopted;
                    walk_dropped |= dropped;
                    exit
                }
                other => other,
            };
            // A refresh that has already finished is adopted before the
            // reap: it read `/proc` while the child still held its pid.
            census = adopt_finished(census, &mut refresh).await;
            match self.try_reap(exit) {
                ReapAttempt::Reaped(state, settling) => {
                    // A walk still in flight here (the exit could not be read
                    // without reaping, so none was awaited above) is dropped
                    // (detached), never adopted: it may read `/proc` after
                    // this reap, once the child's pid is free for an
                    // unrelated process, and only sightings taken while the
                    // child held its pid may later authorize a group signal
                    // (`descendants::Leftovers`). Every adopted walk
                    // finished before this reap. What it may have sighted
                    // is unproven, so the verdict is orphan-risk/uncertain.
                    walk_dropped |= drop_unfinished(self.id, &mut refresh);
                    self.end_after_reap(census, state, walk_dropped).await;
                    #[cfg(test)]
                    hold_reaper_end(self.id).await;
                    drop(settling);
                    return;
                }
                ReapAttempt::ReapedElsewhere => {
                    self.end_after_reap_elsewhere().await;
                    return;
                }
                ReapAttempt::Finished => return,
                ReapAttempt::Pending => {}
            }
            // Someone else finalized the channel (`observe`/`stop`): done.
            if !output_capture::final_frame_owed(&self.outputs, self.id) {
                return;
            }
            if !output_closed && !output_capture::readers_active(&self.outputs, self.id) {
                output_closed = true;
                phase_began = std::time::Instant::now();
            }
            let elapsed = phase_began.elapsed();
            if output_closed && elapsed >= self.pacing.slow_window && !logged_long_running {
                logged_long_running = true;
                tracing::warn!(
                    pid = self.id.0,
                    after = ?self.pacing.slow_window,
                    "child closed its output but is still running; \
                     polling for its exit at a slow rate"
                );
            }
            // Keep the census fresh while the child lives: a procfs walk
            // costs far more than a `try_wait`, so it runs on the blocking
            // pool, every `census_refresh` early in a phase and every
            // `census_idle_refresh` after.
            let interval = self.pacing.census_interval(elapsed);
            if refresh.is_none() && census_at.elapsed() >= interval {
                let (id, bound, recorded) = (self.id, self.pacing.census_bound, census.clone());
                let (walks, exiting) = (Arc::clone(&self.walks), Arc::clone(&exiting));
                let (not_before, shared) = (census_from, Arc::clone(&self.recorded));
                // Marked before the task is queued, so a Stop that finds the
                // child exited never reads the shared census while this walk
                // is about to publish (`Recorded::census_after_refresh`).
                let in_flight = shared.begin_refresh();
                refresh = Some(tokio::task::spawn_blocking(move || {
                    let _in_flight = in_flight;
                    refresh_census(recorded, id, bound, &walks, &exiting, not_before, &shared)
                }));
                // Timed from the request, not from the walk's start: a
                // refresh that waits for another child's walk starts its own
                // later, and timing from that would push the next refresh
                // past this child's next poll (#197).
                census_at = std::time::Instant::now();
                // Once adopted, the census holds a walk that started at or
                // after this request.
                census_from = census_at;
            }
            // Stamp again so a long sleep is preceded by a fresh poll time.
            output_capture::note_reap_poll(&self.outputs, self.id);
            if output_closed {
                tokio::time::sleep(self.pacing.interval(elapsed)).await;
            } else {
                // The last reader's end wakes the reaper at once: a child
                // whose output closes is normally exiting.
                let _ = tokio::time::timeout(
                    self.pacing.open_interval(elapsed),
                    self.readers_done.notified(),
                )
                .await;
            }
        }
    }

    /// The child has exited and is not reaped yet: complete `census` and
    /// read the child's group, while the zombie still holds its pid.
    ///
    /// A walk still in flight (`refresh`) may be the only one to have
    /// sighted a descendant that left the group just before the exit: it is
    /// awaited and adopted now (#197). A refresh still waiting for another
    /// child's walk folds that walk once it ends instead of taking its own
    /// (`exiting`), so this costs the rest of one walk, at most
    /// `ReapPacing::in_flight_wait`. The last element of the result is
    /// whether such a walk was still unfinished at that bound and dropped.
    async fn at_exit(
        &self,
        census: Census,
        refresh: Option<JoinHandle<Census>>,
        exiting: &std::sync::atomic::AtomicBool,
    ) -> (Census, ExitCensus, bool) {
        let (census, dropped) = match refresh {
            Some(handle) => {
                self.walks.raise_exiting(exiting);
                #[cfg(test)]
                EXIT_WAITS
                    .lock()
                    .expect("exit wait counter poisoned")
                    .push(self.id.0);
                adopt_in_flight(census, handle, self.id, self.pacing.in_flight_wait).await
            }
            None => (census, false),
        };
        let (id, started) = (self.id, self.started);
        let exit = tokio::task::spawn_blocking(move || {
            take_exit_group(id, started, ExitCensus::Exited(Vec::new()))
        })
        .await
        .unwrap_or(ExitCensus::Exited(Vec::new()));
        #[cfg(test)]
        hold_reaper_at_exit(self.id).await;
        (census, exit, dropped)
    }

    /// Give the readers the exit grace, counted from now: `true` when one
    /// is still running after it.
    async fn readers_outlast_grace(&self) -> bool {
        let until = std::time::Instant::now() + self.pacing.exit_grace;
        loop {
            if !output_capture::readers_active(&self.outputs, self.id) {
                return false;
            }
            let left = until.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return true;
            }
            let _ = tokio::time::timeout(left, self.readers_done.notified()).await;
        }
    }

    /// This reaper reaped the child: give its readers the exit grace, then
    /// settle the verdict and record it. The census is read on the blocking
    /// pool, never on the runtime thread that drives every reader task.
    ///
    /// The caller holds this id's [`SettlingGuard`] across the call, so
    /// until the verdict is recorded `observe` does not report (or finalize
    /// with) the reap-derived state and `stop` waits for it. The grace is
    /// shorter than `settle_wait`, which bounds that wait.
    async fn end_after_reap(
        &self,
        census: Census,
        reaped: ProcessTerminalState,
        walk_dropped: bool,
    ) {
        // Read, not taken: kept until the verdict is recorded, so a shutdown
        // while it is owed ends them (S18).
        let trusted = lock_recovery::lock(&self.exit_members, "group_records")
            .get(&self.id)
            .cloned()
            .unwrap_or_default();
        let lingering = self.readers_outlast_grace().await;
        let id = self.id;
        let settle_began = std::time::Instant::now();
        let verdict = tokio::task::spawn_blocking(move || {
            #[cfg(test)]
            hold_settle(id);
            self_exit_verdict(&census, id, reaped, lingering, walk_dropped, &trusted)
        })
        .await
        .unwrap_or_else(|error| {
            tracing::error!(%error, "descendant settle task failed; orphan-risk/uncertain");
            SelfExitVerdict::unproven(lingering)
        });
        if settle_began.elapsed() > self.pacing.settle_wait {
            tracing::warn!(
                pid = self.id.0,
                took = ?settle_began.elapsed(),
                "descendant settle took longer than the settle wait"
            );
        }
        record_self_exit_verdict(
            &self.children,
            &self.settling,
            &self.lingering,
            &self.outputs,
            self.id,
            verdict,
        );
        // The run has its verdict: the shutdown no longer reads them.
        take_group_record(&self.exit_members, self.id);
    }

    /// `stop` (or `observe` taking over) reaped the child and records its
    /// state. If the readers still hold the final frame back, give them the
    /// same exit grace, then end the run without them, with that recorded
    /// state. When `observe` reaped it, the group members it read while the
    /// child was a zombie are kept for a later Stop, as on the reaper's own
    /// path; `stop` reads none (it signalled the group while the child
    /// lived).
    async fn end_after_reap_elsewhere(&self) {
        let trusted = take_group_record(&self.exit_members, self.id);
        if !output_capture::final_frame_owed(&self.outputs, self.id) {
            return;
        }
        if self.readers_outlast_grace().await {
            if !trusted.is_empty() {
                let children = lock_recovery::lock(&self.children, "children");
                keep_group_record(&self.lingering, &children, self.id, trusted);
            }
            output_capture::abandon_readers(
                &self.outputs,
                self.id,
                vec![LINGERING_NOTE.to_string()],
            );
        }
    }

    /// One non-blocking reap attempt, through [`reap_after_exit_census`]
    /// with the exit-time census `exit` taken just before. `Reaped` when
    /// this call reaped the child (it is already `Terminal` and ordered, and
    /// the census's group members are kept for its verdict);
    /// `ReapedElsewhere` when someone else did (then `observe`/`stop` own
    /// the state); `Finished` when nothing is left to poll for -- the entry
    /// is gone, or `try_wait` failed (logged).
    fn try_reap(&self, exit: ExitCensus) -> ReapAttempt {
        let (state, settling) = {
            // Never waits for the table: this runs on the runtime thread
            // that also drives every reader task, and `Inner`'s `Drop` holds
            // `children` while it kills and reaps, relying on those readers
            // to drain a killed PTY child (see its doc comment). The reaper
            // polls every child from spawn, flooding ones included, so a
            // busy table is simply polled again later.
            // As every other accessor: a poisoned table is taken as a prior
            // panic left it, so a child that exits by itself still ends its
            // run.
            let Some(mut children) = lock_recovery::try_lock(&self.children, "children") else {
                return ReapAttempt::Pending;
            };
            let Some(tracked) = children.get_mut(&self.id) else {
                return ReapAttempt::Finished;
            };
            let Tracked::Running(child, .., contained) = tracked else {
                return ReapAttempt::ReapedElsewhere;
            };
            // Checked with `children` held (the only nesting of the two
            // locks): a `stop` that registered before this point owns the
            // state it is about to prove.
            if lock_recovery::lock(&self.stopping, "stopping").contains(&self.id) {
                return ReapAttempt::Pending;
            }
            // Only at a read exit: the polls before it cannot reap.
            #[cfg(test)]
            if matches!(exit, ExitCensus::Exited(_)) {
                hold_reaper_before_reap(self.id);
            }
            match reap_after_exit_census(child, exit) {
                Ok(Some((status, members))) => {
                    let state =
                        reaped_or_killed(self.id, status, contained, self.recorded.kill_sent());
                    // Registered in the same critical section as the flip,
                    // so no `observe`/`stop` can see the `Terminal` entry
                    // without also seeing that its verdict is still owed.
                    lock_recovery::lock(&self.settling, "settling")
                        .insert(self.id, std::time::Instant::now());
                    *tracked = Tracked::Terminal(state);
                    keep_group_record(&self.exit_members, &children, self.id, members);
                    (
                        state,
                        SettlingGuard {
                            settling: Arc::clone(&self.settling),
                            id: self.id,
                        },
                    )
                }
                Ok(None) => return ReapAttempt::Pending,
                // Not a confirmed reap; retrying an error learns nothing.
                Err(error) => {
                    // The reaper ends: its `ClaimRelease` gives the claim back.
                    tracing::warn!(
                        pid = self.id.0,
                        %error,
                        "try_wait failed for a child the self-exit reaper polls; \
                         leaving the reap to observe/stop"
                    );
                    return ReapAttempt::Finished;
                }
            }
        };
        // With `children` unlocked, as `observe` does.
        record_terminal_order(&self.children, &self.terminal_order, self.id);
        ReapAttempt::Reaped(state, settling)
    }
}

/// Record the self-exit reaper's verdict as this child's settled terminal
/// state -- only while `id` is still in `settling`. Once `observe` took the
/// settle over it has reported the reap-derived state, so a late verdict is
/// discarded; a run whose readers outlasted the grace is still ended then,
/// with the state `observe` recorded, rather than left open.
///
/// When the verdict carries the group's live members (a reader outlasted
/// the grace), they are kept for a later `stop` ([`Inner::lingering`]),
/// pruned of ids no longer in `children` so the table stays bounded by it.
///
/// The verdict leaves `settling` before its `State` frame can be sent, so a
/// consumer that calls `observe` on receiving the frame sees the settled
/// state. Its notes are staged first, without a state, so nothing that
/// finalizes the channel (a reader's end, or an `observe` that finds the
/// child terminal) can send the frame yet; then `id` leaves `settling`;
/// only then is the state recorded, and whichever finalize runs first
/// delivers the notes with it. (`stop` on a child already terminal returns
/// the recorded state without finalizing.)
///
/// Locks `children`, then `settling`, then `lingering`; `outputs` and then
/// `settling` are each locked alone after.
fn record_self_exit_verdict(
    children: &Mutex<HashMap<ProcessId, Tracked>>,
    settling: &Mutex<HashMap<ProcessId, std::time::Instant>>,
    lingering: &Mutex<HashMap<ProcessId, Vec<GroupMember>>>,
    outputs: &OutputTable,
    id: ProcessId,
    verdict: SelfExitVerdict,
) {
    {
        let mut guard = lock_recovery::lock(children, "children");
        let settling = lock_recovery::lock(settling, "settling");
        if !settling.contains_key(&id) {
            if let Some(Tracked::Terminal(recorded)) = guard.get(&id) {
                tracing::warn!(
                    pid = id.0,
                    settled = ?verdict.state,
                    reported = ?recorded,
                    same_verdict = (*recorded == verdict.state),
                    "late settle verdict discarded; observe already reported \
                     the reap-derived state"
                );
            }
            drop(settling);
            drop(guard);
            if verdict.abandon_readers {
                output_capture::abandon_readers(outputs, id, verdict.notes);
            }
            return;
        }
        if let Some(tracked) = guard.get_mut(&id) {
            *tracked = Tracked::Terminal(verdict.state);
        }
        keep_group_record(lingering, &guard, id, verdict.members);
    }
    output_capture::stage_final_notes(outputs, id, verdict.notes, verdict.abandon_readers);
    lock_recovery::lock(settling, "settling").remove(&id);
    output_capture::record_confirmed_state(outputs, id, verdict.state);
}

/// How long the self-exit reaper, and a `stop` that finds the child exited,
/// wait at the child's exit for a census refresh still in flight
/// (`ReapPacing::in_flight_wait`): one walk takes tens of milliseconds
/// (about 20 ms with 1,400 processes), so this bounds only a walk that is
/// stuck. Past it the walk is dropped and the child's end is reported as
/// orphan-risk/uncertain, never as a clean exit: that walk may be the only
/// one that sighted a descendant that left the process group.
const IN_FLIGHT_REFRESH_WAIT: Duration = Duration::from_secs(1);

/// Adopt a finished census refresh ([`refresh_census`]): it started from a
/// copy of `census`, which has not changed since, so its result replaces
/// it. A refresh task that failed (it panicked, or the runtime is shutting
/// down) changes nothing.
async fn adopt_refresh(census: Census, refresh: JoinHandle<Census>) -> Census {
    adopt_joined(census, refresh.await)
}

/// [`adopt_refresh`] for a refresh still in flight at the child's exit,
/// waiting at most `wait` ([`IN_FLIGHT_REFRESH_WAIT`] by default); past it
/// the refresh is dropped (detached) and the census stands as it is. The
/// flag is `true` for that drop: the walk may be the only one that sighted
/// a descendant, so the caller must not report a clean exit.
async fn adopt_in_flight(
    census: Census,
    mut refresh: JoinHandle<Census>,
    id: ProcessId,
    wait: Duration,
) -> (Census, bool) {
    if let Ok(joined) = tokio::time::timeout(wait, &mut refresh).await {
        (adopt_joined(census, joined), false)
    } else {
        tracing::warn!(
            pid = id.0,
            "a census refresh was still running {wait:?} after the child's exit; reaping \
             without it, so the verdict is orphan-risk/uncertain"
        );
        (census, true)
    }
}

/// Drop (detach) a refresh still in flight at the reap of `id`, and say
/// whether there was one: what it may have sighted is unproven. Off Linux
/// the refresh walks nothing, and the verdict ignores the drop (see
/// `self_exit_verdict`), so the warning is Linux-only.
fn drop_unfinished(id: ProcessId, refresh: &mut Option<JoinHandle<Census>>) -> bool {
    let dropped = refresh.take().is_some();
    #[cfg(target_os = "linux")]
    if dropped {
        tracing::warn!(
            pid = id.0,
            "a census refresh was still in flight when the child was reaped; \
             dropping it, so the verdict is orphan-risk/uncertain"
        );
    }
    #[cfg(not(target_os = "linux"))]
    let _ = id;
    dropped
}

/// `census` with `refresh` folded in when that refresh has already
/// finished, which leaves `refresh` empty; an unfinished one stays.
async fn adopt_finished(census: Census, refresh: &mut Option<JoinHandle<Census>>) -> Census {
    match refresh.take_if(|handle| handle.is_finished()) {
        Some(handle) => adopt_joined(census, handle.await),
        None => census,
    }
}

fn adopt_joined(census: Census, joined: Result<Census, tokio::task::JoinError>) -> Census {
    match joined {
        Ok(refreshed) => refreshed,
        Err(error) => {
            tracing::error!(%error, "census refresh task failed; keeping the earlier census");
            census
        }
    }
}

/// The descendant census `stop` takes before it signals anything and
/// consults again before it reports a clean stop.
///
/// On Linux this is the real thing (`crate::descendants`): a
/// `(pid, starttime)` snapshot of the child's descendants, a verified sweep
/// of whatever survived, and a process-group check -- the machinery that
/// keeps `stop` from claiming a clean stop it cannot prove (VP-001
/// `VP-S6-02`).
#[cfg(target_os = "linux")]
use descendants::Census;

/// The census everywhere else (a unix without `/proc` to walk, and
/// Windows): a deliberate no-op, not an oversight. There is no portable way
/// to enumerate a process's descendants there, so `stop` keeps the
/// behaviour it had before the Linux census existed -- the direct child's
/// own reap, with descendants neither proven stopped nor proven running.
/// That is the same pre-existing gap `src-tauri/src/health.rs` already
/// reports as containment `"unproven"`; reporting every such stop as
/// `orphan-risk/uncertain` would be a regression in what this crate can
/// say, not an improvement in what it can prove.
///
/// Generic over the process-group argument (`nix`'s `Pid` on unix, nothing
/// on Windows) so one placeholder serves every call site.
#[cfg(not(target_os = "linux"))]
#[derive(Clone)]
struct Census;

#[cfg(not(target_os = "linux"))]
impl Census {
    fn take<P>(_child: P) -> Self {
        Self
    }

    // Without `/proc` the reaper records nothing, so there is nothing for
    // a Stop to fold in; only `unix::stop` calls this.
    #[cfg_attr(not(unix), allow(dead_code))]
    fn take_at_stop<P, R>(_child: P, _recorded: R, _bound: usize) -> Self {
        Self
    }

    // Nothing is recorded here, so there is nothing to union or to cover.
    #[cfg_attr(not(unix), allow(dead_code))]
    fn union_of(own: &Self, _others: &[Self], _bound: usize) -> (Self, bool) {
        (own.clone(), false)
    }

    #[allow(clippy::unused_self)]
    #[cfg_attr(not(unix), allow(dead_code))]
    fn sweep_survivors(&self) -> bool {
        true
    }

    // Takes `&self` it does not read, so this stub keeps the exact shape
    // the Linux census has and `stop` stays one platform-independent call
    // site (`clippy::unused_self` would have it an associated function).
    // The call sites are unix-only: `windows::stop` proves its stop with the
    // child's job, not a census, so on Windows the stub is compiled but
    // never used.
    #[allow(clippy::unused_self)]
    #[cfg_attr(not(unix), allow(dead_code))]
    fn settle<P>(&self, _pgid: P, reaped: ProcessTerminalState) -> ProcessTerminalState {
        reaped
    }
}

/// The pid as the kernel's `pid_t`. A pid beyond `i32::MAX` cannot be a real
/// one (`pid_max` is far lower), so the clamp is never a live id.
#[cfg(unix)]
fn pid_of(id: ProcessId) -> nix::unistd::Pid {
    nix::unistd::Pid::from_raw(i32::try_from(id.0).unwrap_or(i32::MAX))
}

/// Whether `pgid` is still the process group `members` were recorded in
/// (`descendants::member_still_in_group`): only then may a self-exited
/// child's group be signalled by its id.
#[cfg(target_os = "linux")]
fn group_still_original(pgid: nix::unistd::Pid, members: &[GroupMember]) -> bool {
    descendants::member_still_in_group(pgid, members)
}

/// Without `/proc` no member is ever recorded, so nothing is provable.
#[cfg(all(unix, not(target_os = "linux")))]
fn group_still_original(_pgid: nix::unistd::Pid, _members: &[GroupMember]) -> bool {
    false
}

/// What is known about a child's exit before it is reaped
/// ([`reap_after_exit_census`]).
///
/// Only Linux can tell an exit without reaping: `nix` offers `waitid` there
/// and not on Apple targets (calling libc's would need `unsafe`, which this
/// crate denies), and without `/proc` a group walk would see nothing anyway.
/// Elsewhere every census is `Unknown`, which reaps as before.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
enum ExitCensus {
    /// The child has not exited: it is not reaped now.
    Running,
    /// The child has exited and is still an unreaped zombie; these are the
    /// members of its process group read meanwhile ([`take_exit_group`]).
    Exited(Vec<GroupMember>),
    /// Whether it exited could not be read without reaping it: the reap
    /// goes ahead, as it did before this census existed, and nothing it
    /// finds may authorize a signal.
    Unknown,
}

/// Whether `id` has exited, read without reaping it:
/// `waitid(P_PID, pid, WEXITED | WNOHANG | WNOWAIT)` leaves the zombie in
/// place, so its pid -- the id of its process group -- stays allocated.
#[cfg(target_os = "linux")]
fn peek_exit(id: ProcessId) -> ExitCensus {
    use nix::sys::wait::{Id, WaitPidFlag, WaitStatus, waitid};
    let flags = WaitPidFlag::WEXITED | WaitPidFlag::WNOHANG | WaitPidFlag::WNOWAIT;
    match waitid(Id::Pid(pid_of(id)), flags) {
        Ok(WaitStatus::StillAlive) => ExitCensus::Running,
        Ok(_) => ExitCensus::Exited(Vec::new()),
        Err(errno) => {
            tracing::debug!(
                pid = id.0,
                %errno,
                "waitid(WNOWAIT) failed; reaping without an exit-time group census"
            );
            ExitCensus::Unknown
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn peek_exit(id: ProcessId) -> ExitCensus {
    let _ = id;
    ExitCensus::Unknown
}

/// What the shutdown does with one run's processes (S18, L121).
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShutdownClass {
    /// Running as `observe` says: its leader alive (or ended and not reaped
    /// yet), or reaped with its verdict still owed. Everything proved of it
    /// is ended.
    Running,
    /// A stop was asked for while it ran ([`Inner::asked_to_stop`]):
    /// everything proved of it is ended, whatever its verdict.
    AskedToStop,
    /// It ended by itself and has its verdict: nothing of it is touched.
    EndedByItself,
}

/// [`ShutdownClass`] from what `observe` answers from: whether the entry is
/// still unreaped, how long a self-exit verdict has been owed (`observe`
/// stops waiting for it at `settle_wait`), whether a stop is sweeping it,
/// and whether a stop was asked for while it ran.
#[cfg(target_os = "linux")]
fn shutdown_class(
    unreaped: bool,
    settling_for: Option<Duration>,
    sweeping: bool,
    asked: bool,
    settle_wait: Duration,
) -> ShutdownClass {
    if asked {
        ShutdownClass::AskedToStop
    } else if unreaped || sweeping || settling_for.is_some_and(|owed| owed < settle_wait) {
        ShutdownClass::Running
    } else {
        ShutdownClass::EndedByItself
    }
}

/// Whether `observe` defers to the self-exit reaper that holds `claim`: it
/// has polled (or claimed) within `stall_grace`. The one rule `observe` and
/// [`TokioProcessSupervisor::live_count`] share, so a close never counts a
/// child that `observe` would find ended.
fn reaper_defers(claim: Option<&output_capture::ReaperClaim>, stall_grace: Duration) -> bool {
    claim
        .is_some_and(|claim| claim.last_poll_at.unwrap_or(claim.claimed_at).elapsed() < stall_grace)
}

/// Fill an `Exited` census with the members of the child's process group,
/// read while the zombie still holds the group's id
/// (`descendants::exit_group_census`). Blocking: a procfs walk.
fn take_exit_group(id: ProcessId, started: ChildStart, census: ExitCensus) -> ExitCensus {
    #[cfg(target_os = "linux")]
    if matches!(census, ExitCensus::Exited(_)) {
        return ExitCensus::Exited(descendants::exit_group_census(pid_of(id), started));
    }
    let _ = (id, started);
    census
}

/// [`peek_exit`] then [`take_exit_group`], in one blocking call.
fn take_exit_census(id: ProcessId, started: ChildStart) -> ExitCensus {
    take_exit_group(id, started, peek_exit(id))
}

/// The child's start time (`proc(5)` field 22), read right after spawn:
/// the exit census trusts the group of a zombie only when the zombie has
/// it (`descendants::exit_group_census`). `None` if it could not be read,
/// and then the exit census trusts no one; always `None` without `/proc`,
/// where there is no exit census either.
type ChildStart = Option<u64>;

/// The start time recorded at spawn for `id`, if it is tracked as running
/// (`None` otherwise), for `observe`. Takes `children` only for this read;
/// the self-exit reaper is handed the value at spawn instead, so its
/// `Exited` branch never waits for the table.
fn running_start(
    children: &Mutex<HashMap<ProcessId, Tracked>>,
    id: ProcessId,
) -> Option<ChildStart> {
    match lock_recovery::lock(children, "children").get(&id) {
        Some(Tracked::Running(_, started, ..)) => Some(*started),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
fn read_child_start(id: ProcessId) -> ChildStart {
    descendants::start_time(pid_of(id))
}

#[cfg(not(target_os = "linux"))]
fn read_child_start(id: ProcessId) -> ChildStart {
    let _ = id;
    None
}

/// The one way the self-exit reaper and `observe` reap a child: never
/// ahead of its exit-time census. A child known to be running is not
/// reaped at all; an exited one is reaped (`try_wait`, which keeps Tokio's
/// `Child` aware of it) together with the group members read while it was a
/// zombie, which may later authorize Stop to signal that group exactly like
/// sightings made while it lived. `None` when there is nothing to reap.
fn reap_after_exit_census(
    child: &mut Child,
    census: ExitCensus,
) -> std::io::Result<Option<(std::process::ExitStatus, Vec<GroupMember>)>> {
    let members = match census {
        ExitCensus::Running => return Ok(None),
        ExitCensus::Exited(members) => members,
        ExitCensus::Unknown => Vec::new(),
    };
    Ok(child.try_wait()?.map(|status| (status, members)))
}

/// Keep `members` for `id` in `records`, pruned of ids no longer in
/// `children` so the table stays bounded by it. Called with `children`
/// locked; locks `records` after it.
fn keep_group_record(
    records: &Mutex<HashMap<ProcessId, Vec<GroupMember>>>,
    children: &HashMap<ProcessId, Tracked>,
    id: ProcessId,
    members: Vec<GroupMember>,
) {
    if members.is_empty() {
        return;
    }
    let mut records = lock_recovery::lock(records, "group_records");
    records.retain(|kept, _| children.contains_key(kept));
    records.insert(id, members);
}

/// Take what [`keep_group_record`] kept for `id`, if anything.
fn take_group_record(
    records: &Mutex<HashMap<ProcessId, Vec<GroupMember>>>,
    id: ProcessId,
) -> Vec<GroupMember> {
    lock_recovery::lock(records, "group_records")
        .remove(&id)
        .unwrap_or_default()
}

/// Take a descendant census for `id` now.
///
/// What it can see depends on when it runs. A census names the processes
/// that are still the child's descendants at that instant; they are
/// reparented to init the moment the child *exits*, not when it is reaped,
/// so a walk after the exit sees none of them. The self-exit reaper
/// therefore walks from spawn, while the child lives, and merges every walk
/// (`crate::descendants` states the interval and its blind spot); a helper
/// that stayed in the child's group is also caught afterwards by the
/// process-group check, but one that called `setsid` only by a walk that
/// saw it while the child lived.
fn take_census(id: ProcessId) -> Census {
    #[cfg(test)]
    CENSUS_TAKES
        .lock()
        .expect("census counter poisoned")
        .push(id.0);
    #[cfg(test)]
    assert!(
        !FAILING_CENSUSES
            .lock()
            .expect("failing censuses poisoned")
            .contains(&id.0),
        "census walk panicked on purpose (test)"
    );
    #[cfg(unix)]
    {
        Census::take(pid_of(id))
    }
    #[cfg(not(unix))]
    {
        let _ = id;
        Census::take(())
    }
}

/// [`take_census`] on the blocking pool (a procfs walk must not run on the
/// runtime thread that drives every reader task). A task that fails (it
/// panicked, or the runtime is shutting down) is not retried here, on that
/// thread: the census is recorded as unavailable ([`census_task_failed`]).
async fn take_census_blocking(id: ProcessId) -> Census {
    match tokio::task::spawn_blocking(move || take_census(id)).await {
        Ok(census) => census,
        Err(error) => {
            tracing::error!(%error, "census task failed; recording the census as unavailable");
            census_task_failed()
        }
    }
}

/// The census of a failed census task: nothing was seen, so on Linux no
/// clean exit can be claimed from it (the verdict is `OrphanRiskUncertain`).
#[cfg(target_os = "linux")]
fn census_task_failed() -> Census {
    Census::Unavailable(descendants::Unproven::CensusTaskFailed)
}

/// Without `/proc` the census records nothing either way.
#[cfg(not(target_os = "linux"))]
fn census_task_failed() -> Census {
    Census
}

/// Fold a walk of `/proc` into `census` for `id`, keeping at most `bound`
/// sightings (`descendants::Census::refresh`: sightings no longer alive are
/// forgotten, everything alive is kept). The walk is shared with the
/// supervisor's other children ([`SharedWalks::walk_how`]), and started no
/// earlier than this call, unless `exiting` is raised (the child exited)
/// while it waits for the walk in flight: that walk is folded if it
/// started at or after `not_before`, when `census` was taken at the latest,
/// and none otherwise. Blocking: it may wait for a walk in flight, or walk.
///
/// A census that folded a walk is shared with Stop (`recorded`) the moment
/// it is folded, not when the reaper adopts it at its next poll, up to a
/// poll interval later (#199): the reaper's census does not change while a
/// refresh runs, so this is the census it will adopt. One that folded none
/// is not shared: it is the census already shared, and a refresh at the
/// exit must not replace the one a detached walk shared meanwhile.
fn refresh_census(
    census: Census,
    id: ProcessId,
    bound: usize,
    walks: &SharedWalks,
    exiting: &std::sync::atomic::AtomicBool,
    not_before: std::time::Instant,
    recorded: &RecordedCensus,
) -> Census {
    #[cfg(test)]
    CENSUS_TAKES
        .lock()
        .expect("census counter poisoned")
        .push(id.0);
    #[cfg(target_os = "linux")]
    {
        match walks.walk_how(id, exiting, not_before).0 {
            Some(walk) => {
                lock_recovery::lock(&recorded.known, "recorded_known").fold(
                    &walk.walk,
                    pid_of(id),
                    bound,
                );
                let refreshed = census.refresh(&walk.walk, pid_of(id), bound);
                // Shared only: the fold above already kept what this walk
                // proved, and the census may still name a descendant the
                // walk shows a zombie.
                share_census(recorded, &refreshed);
                refreshed
            }
            None => census,
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        // Nothing to walk: the stub census records nothing.
        let _ = (id, bound, walks, exiting, not_before, recorded);
        census
    }
}

/// Share `census` with a Stop that lands before the child's reap
/// ([`RecordedCensus`]), and keep what it sighted among the descendants
/// proved for the shutdown ([`Recorded::known`]).
fn record_census(recorded: &RecordedCensus, census: &Census, bound: usize) {
    #[cfg(target_os = "linux")]
    lock_recovery::lock(&recorded.known, "recorded_known").add(census, bound);
    #[cfg(not(target_os = "linux"))]
    let _ = bound;
    share_census(recorded, census);
}

/// Share `census` with a Stop that lands before the child's reap
/// ([`RecordedCensus`]).
fn share_census(recorded: &RecordedCensus, census: &Census) {
    *lock_recovery::lock(&recorded.census, "recorded_census") = Some(census.clone());
}

/// One `/proc` walk at a time per supervisor, shared by every running
/// child's census refresh (#197). A walk reads every process on the host,
/// so walking once per child made the cost grow with the number of
/// children. A refresh now folds only a walk that started at or after it
/// was requested, exactly as when each child walked for itself, so sharing
/// never makes a child's census older and its detection window is
/// unchanged: it reuses a walk another child's refresh took meanwhile,
/// waits for the walk in flight and takes the next one with every other
/// refresh that queued behind it, or else walks. Reusing any walk started
/// within the child's interval instead let the newest walk be nearly two
/// intervals old at the child's exit (independent verification of #197).
/// A walk in flight for [`STUCK_WALK`] is taken for stuck: until it ends,
/// refreshes stop waiting for it and walk on their own, as when each child
/// walked for itself, so a stuck walk stalls only its own refresh. Once a
/// child's exit is noticed its refresh starts no walk: it folds the walk
/// in flight it waits for, if that walk started after the census it folds
/// into, so the exit waits for the rest of one walk, not two.
#[cfg(target_os = "linux")]
#[derive(Default)]
struct SharedWalks {
    state: Mutex<WalkState>,
    /// Notified whenever a walk finishes (or its walker unwinds).
    finished: std::sync::Condvar,
}

/// How old another child's walk may grow while a refresh waits for it:
/// past this it is taken for stuck, and the refreshes walk on their own.
/// One walk takes tens of milliseconds (about 20 ms with 1,400 processes),
/// so this bounds only a walk that is stuck.
#[cfg(target_os = "linux")]
const STUCK_WALK: Duration = Duration::from_secs(1);

/// Without `/proc` there is nothing to walk or share.
#[cfg(not(target_os = "linux"))]
#[derive(Default)]
struct SharedWalks;

#[cfg(not(target_os = "linux"))]
impl SharedWalks {
    /// Raise `exiting`: no refresh walks here anyway.
    #[expect(
        clippy::unused_self,
        reason = "the Linux counterpart takes the walks' lock"
    )]
    fn raise_exiting(&self, exiting: &std::sync::atomic::AtomicBool) {
        exiting.store(true, std::sync::atomic::Ordering::Release);
    }
}

#[cfg(target_os = "linux")]
#[derive(Default)]
struct WalkState {
    /// The latest finished walk.
    latest: Option<Arc<TimedWalk>>,
    /// The shared walk being taken right now, if one is: when it started,
    /// and the pid of the child whose refresh takes it.
    in_flight: Option<(std::time::Instant, u32)>,
    /// When the stuck walk last warned about started: each stuck walk is
    /// warned about once.
    warned_stuck: Option<std::time::Instant>,
    /// How many refreshes are waiting for a walk to finish; unit tests
    /// wait on it instead of sleeping ([`SharedWalks::queue`]).
    #[cfg(test)]
    waiting: usize,
    /// A unit test's own stuck bound, longer than [`STUCK_WALK`] for a
    /// test that holds a walk for longer while refreshes wait for it.
    #[cfg(test)]
    stuck_after: Option<Duration>,
}

#[cfg(target_os = "linux")]
impl WalkState {
    /// Record `walk` as the latest finished walk, unless a newer one
    /// already is: a stuck walk that ends late must not replace the walks
    /// taken past it.
    fn publish(&mut self, walk: Arc<TimedWalk>) {
        if self
            .latest
            .as_ref()
            .is_none_or(|latest| latest.started < walk.started)
        {
            self.latest = Some(walk);
        }
    }
}

/// A finished walk and when it started.
#[cfg(target_os = "linux")]
struct TimedWalk {
    started: std::time::Instant,
    walk: descendants::Walk,
}

/// How a refresh got its walk ([`SharedWalks::walk_how`]), for its trace.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum How {
    /// A walk another refresh took after this one asked, already finished.
    Reused,
    /// The walk in flight, or the one after it, once waited for.
    Waited,
    /// A shared walk taken here.
    Walked,
    /// A walk of its own, the walk in flight being stuck.
    PastStuck,
    /// At the child's exit, the walk in flight it waited for.
    InFlightAtExit,
    /// At the child's exit, none: a walk started after the exit cannot
    /// link a descendant to the child.
    NoneAtExit,
}

#[cfg(target_os = "linux")]
impl SharedWalks {
    /// [`Self::walk_how`] for a child that is not exiting, without how
    /// the walk was got.
    #[cfg(test)]
    fn walk(&self, id: ProcessId) -> Arc<TimedWalk> {
        let not_exiting = std::sync::atomic::AtomicBool::new(false);
        self.walk_how(id, &not_exiting, std::time::Instant::now())
            .0
            .expect("a child that is not exiting always gets a walk")
    }

    /// A walk for `id`'s census that started at or after this call, and
    /// how it was got: the latest finished walk if it did, else the one in
    /// flight once it finishes if that one did, else a new walk taken here
    /// and shared with the refreshes that queue behind it, or, while the
    /// walk in flight is stuck ([`STUCK_WALK`]), one of `id`'s own.
    /// Blocking.
    ///
    /// Once `exiting` is raised ([`Self::raise_exiting`], when the reaper
    /// notices the child's exit) no walk is started: the child's
    /// descendants are already reparented, so a later walk cannot link one
    /// to the child. The walk in flight this refresh waits for is folded
    /// once it ends, though it started before the request, if it started
    /// at or after `not_before` (when the census this refresh folds into
    /// was taken, at the latest): an earlier walk would drop, as no longer
    /// alive, what that census sighted since. Otherwise there is no walk to
    /// fold.
    fn walk_how(
        &self,
        id: ProcessId,
        exiting: &std::sync::atomic::AtomicBool,
        not_before: std::time::Instant,
    ) -> (Option<Arc<TimedWalk>>, How) {
        let requested = std::time::Instant::now();
        let mut state = self.lock();
        let mut waited = false;
        // The walk in flight this refresh last chose to wait for.
        let mut awaited = None;
        let (walk, how) = loop {
            if let Some(latest) = state
                .latest
                .as_ref()
                .filter(|walk| walk.started >= requested)
            {
                break (
                    Some(Arc::clone(latest)),
                    if waited { How::Waited } else { How::Reused },
                );
            }
            #[cfg(test)]
            let stuck_after = state.stuck_after.unwrap_or(STUCK_WALK);
            #[cfg(not(test))]
            let stuck_after = STUCK_WALK;
            if exiting.load(std::sync::atomic::Ordering::Acquire) {
                if let Some(latest) = state
                    .latest
                    .as_ref()
                    .filter(|walk| Some(walk.started) == awaited && walk.started >= not_before)
                {
                    break (Some(Arc::clone(latest)), How::InFlightAtExit);
                }
                let still_awaited = state.in_flight.is_some_and(|(started, _)| {
                    Some(started) == awaited && started.elapsed() < stuck_after
                });
                if !still_awaited {
                    break (None, How::NoneAtExit);
                }
            }
            let Some((started, walker)) = state.in_flight else {
                let started = std::time::Instant::now();
                state.in_flight = Some((started, id.0));
                drop(state);
                break (Some(self.take_shared(id, started)), How::Walked);
            };
            let age = started.elapsed();
            if age >= stuck_after {
                let first = state.warned_stuck != Some(started);
                state.warned_stuck = Some(started);
                // Logged without the lock: a slow subscriber must not hold
                // up every other refresh.
                drop(state);
                if first {
                    tracing::warn!(
                        pid = walker,
                        "a census walk of /proc has been running for {age:?}; \
                         census refreshes walk on their own until it ends"
                    );
                }
                break (Some(self.take_own(id)), How::PastStuck);
            }
            awaited = Some(started);
            #[cfg(test)]
            {
                state.waiting += 1;
            }
            state = lock_recovery::wait_timeout(
                &self.finished,
                &self.state,
                state,
                stuck_after.saturating_sub(age),
                "walks",
            )
            .0;
            #[cfg(test)]
            {
                state.waiting -= 1;
            }
            waited = true;
        };
        // `took` runs from the request until the walk is in hand: the wait,
        // and the walk itself when this refresh took it.
        tracing::trace!(
            pid = id.0,
            ?how,
            took = ?requested.elapsed(),
            walk_age = ?walk.as_ref().map(|walk| walk.started.elapsed()),
            "census refresh got its walk of /proc"
        );
        (walk, how)
    }

    /// Raise `exiting` under the walks' lock, which [`Self::walk_how`] holds
    /// while it reads the flag and decides to walk: no refresh can read it
    /// unset and then start a walk after this.
    fn raise_exiting(&self, exiting: &std::sync::atomic::AtomicBool) {
        let _state = self.lock();
        exiting.store(true, std::sync::atomic::Ordering::Release);
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, WalkState> {
        lock_recovery::lock(&self.state, "walks")
    }

    /// The shared walk, marked in flight at `started`: it ends, records
    /// itself and wakes the refreshes queued behind it through [`Walking`],
    /// even if the walker unwinds.
    fn take_shared(&self, id: ProcessId, started: std::time::Instant) -> Arc<TimedWalk> {
        let mut walking = Walking {
            walks: self,
            done: None,
        };
        let walk = Arc::new(take_timed(id, started));
        walking.done = Some(Arc::clone(&walk));
        walk
    }

    /// A walk of `id`'s own past a stuck one, outside the shared walk. It
    /// becomes the latest walk unless a newer one already is, and wakes the
    /// refreshes waiting, which fold it if it started after they asked.
    fn take_own(&self, id: ProcessId) -> Arc<TimedWalk> {
        let walk = Arc::new(take_timed(id, std::time::Instant::now()));
        self.lock().publish(Arc::clone(&walk));
        self.finished.notify_all();
        walk
    }
}

/// Read the whole process table for `id`'s census refresh, as a walk that
/// started at `started`. Blocking.
#[cfg(target_os = "linux")]
fn take_timed(id: ProcessId, started: std::time::Instant) -> TimedWalk {
    #[cfg(test)]
    PROC_WALKS.lock().expect("walk counter poisoned").push(id.0);
    #[cfg(test)]
    let held = take_held_walk(id);
    #[cfg(not(test))]
    let _ = id;
    let walk = TimedWalk {
        started,
        walk: descendants::Walk::take(),
    };
    #[cfg(test)]
    if let Some(held) = held {
        held.hold();
    }
    walk
}

/// The shared walk in flight: when dropped (once it finished, or if the
/// walker unwinds) it records the walk, if any, clears the walk in flight
/// and wakes every refresh waiting for it, so no refresh can wait forever.
#[cfg(target_os = "linux")]
struct Walking<'a> {
    walks: &'a SharedWalks,
    done: Option<Arc<TimedWalk>>,
}

#[cfg(target_os = "linux")]
impl Drop for Walking<'_> {
    fn drop(&mut self) {
        let mut state = self.walks.lock();
        if let Some(walk) = self.done.take() {
            state.publish(walk);
        }
        state.in_flight = None;
        drop(state);
        self.walks.finished.notify_all();
    }
}

/// Every pid a census was taken for, in order; unit tests count their own.
#[cfg(test)]
static CENSUS_TAKES: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// The pid of every child whose reaper, at the child's exit, raised
/// `exiting` and is about to wait for its refresh in flight; unit tests
/// wait on it instead of sleeping.
#[cfg(test)]
static EXIT_WAITS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// The pid of every child whose `stop` found it exited and is about to wait
/// for its census refresh in flight; unit tests wait on it instead of
/// sleeping.
#[cfg(all(test, target_os = "linux"))]
static STOP_WAITS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// The pid of the child whose census refresh read the whole process table,
/// once per full `/proc` walk; unit tests count their own children's.
#[cfg(all(test, target_os = "linux"))]
static PROC_WALKS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// A unit test's hold on the next census refresh of a child: that walk
/// reads `/proc` as usual, says so on `walked`, then waits for `release`
/// (a message, or the test dropping its sender) before it returns, so it
/// stays in flight for as long as the test needs. With `unwind`, the
/// walker panics once released instead of returning.
#[cfg(all(test, target_os = "linux"))]
struct HeldWalk {
    pid: u32,
    walked: std::sync::mpsc::Sender<()>,
    release: std::sync::mpsc::Receiver<()>,
    unwind: bool,
}

#[cfg(all(test, target_os = "linux"))]
impl HeldWalk {
    fn hold(self) {
        let _ = self.walked.send(());
        let _ = self.release.recv();
        assert!(!self.unwind, "a held walk unwinds, as its unit test asked");
    }
}

#[cfg(all(test, target_os = "linux"))]
impl SharedWalks {
    /// How many refreshes are waiting for a walk, and whether a walk is in
    /// flight.
    fn queue(&self) -> (usize, bool) {
        let state = self.lock();
        (state.waiting, state.in_flight.is_some())
    }

    /// When the latest finished walk started, if there is one.
    fn latest_started(&self) -> Option<std::time::Instant> {
        self.lock().latest.as_ref().map(|walk| walk.started)
    }

    /// Take a walk for stuck only once it is `bound` old.
    fn set_stuck_bound(&self, bound: Duration) {
        self.lock().stuck_after = Some(bound);
    }
}

#[cfg(all(test, target_os = "linux"))]
impl HookEntry for HeldWalk {
    fn pid(&self) -> u32 {
        self.pid
    }
}

/// Holds registered by unit tests; each is taken by the first `/proc` walk
/// taken for its child's refresh after it was registered.
#[cfg(all(test, target_os = "linux"))]
static HELD_WALKS: Mutex<Vec<HeldWalk>> = Mutex::new(Vec::new());

#[cfg(all(test, target_os = "linux"))]
fn take_held_walk(id: ProcessId) -> Option<HeldWalk> {
    let mut held = HELD_WALKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let at = held.iter().position(|walk| walk.pid == id.0)?;
    Some(held.remove(at))
}

/// Pids whose self-exit settle a unit test holds for the given time, so a
/// settle can be made to outlast the settle wait without a sweep.
#[cfg(test)]
static HELD_SETTLES: Mutex<Vec<(u32, Duration)>> = Mutex::new(Vec::new());

/// Sleep for the time a unit test registered for `id` in [`HELD_SETTLES`].
#[cfg(test)]
fn hold_settle(id: ProcessId) {
    let held = HELD_SETTLES
        .lock()
        .expect("held settles poisoned")
        .iter()
        .find(|(pid, _)| *pid == id.0)
        .map(|(_, hold)| *hold);
    if let Some(hold) = held {
        std::thread::sleep(hold);
    }
}

/// Pids whose self-exit reaper a unit test makes panic at its next poll,
/// so a reaper task that ends without reaping can be exercised.
#[cfg(test)]
static PANICKING_REAPERS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Panic when a unit test registered `id` in [`PANICKING_REAPERS`].
#[cfg(test)]
fn panic_if_reaper_registered(id: ProcessId) {
    let registered = PANICKING_REAPERS
        .lock()
        .expect("panicking reapers poisoned")
        .contains(&id.0);
    assert!(!registered, "self-exit reaper panicked on purpose (test)");
}

/// Pids whose reaper a unit test holds for the given time after the
/// verdict is recorded and before the reaper task ends.
#[cfg(test)]
static HELD_REAPER_ENDS: Mutex<Vec<(u32, Duration)>> = Mutex::new(Vec::new());

/// Wait for the time a unit test registered for `id` in [`HELD_REAPER_ENDS`].
#[cfg(test)]
async fn hold_reaper_end(id: ProcessId) {
    let held = HELD_REAPER_ENDS
        .lock()
        .expect("held reaper ends poisoned")
        .iter()
        .find(|(pid, _)| *pid == id.0)
        .map(|(_, hold)| *hold);
    if let Some(hold) = held {
        tokio::time::sleep(hold).await;
    }
}

/// Pids whose reaper a unit test holds once it has read the child's exit,
/// before it tries to reap, for as long as the pid stays here; each hold is
/// recorded in [`REACHED_EXITS`] as it begins.
#[cfg(test)]
static HELD_EXITS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Pids whose reaper has begun a hold of [`HELD_EXITS`].
#[cfg(test)]
static REACHED_EXITS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Hold `id`'s reaper while a unit test keeps `id` in [`HELD_EXITS`].
#[cfg(test)]
async fn hold_reaper_at_exit(id: ProcessId) {
    let held = || {
        HELD_EXITS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&id.0)
    };
    if !held() {
        return;
    }
    REACHED_EXITS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(id.0);
    while held() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Pids whose reaper a unit test holds inside its `children` critical
/// section, after the `stopping` check passed and before it reaps, for as
/// long as the pid stays here; each hold is recorded in [`REACHED_REAPS`]
/// as it begins. A `stop` is held the same way at the start of its
/// descendant sweep (`unix::settled`), once its direct child is reaped and
/// before the settled state is recorded; the reaper never reaches its own
/// hold for a pid being stopped, so the two cannot meet.
#[cfg(test)]
static HELD_REAPS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Pids whose reaper has begun a hold of [`HELD_REAPS`].
#[cfg(test)]
static REACHED_REAPS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Hold `id`'s reaper, with `children` locked and the exit read, while a unit test keeps `id`
/// in [`HELD_REAPS`]. Synchronous: the caller holds a `std` lock, so the
/// wait is a thread sleep, not an await.
#[cfg(test)]
fn hold_reaper_before_reap(id: ProcessId) {
    let held = || {
        HELD_REAPS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&id.0)
    };
    if !held() {
        return;
    }
    // A hold armed as `ONCE_REAPS` is claimed by the first thread to reach
    // it; any later one passes (see `HeldReap::once`).
    {
        let mut once = ONCE_REAPS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(at) = once.iter().position(|armed| *armed == id.0) {
            once.remove(at);
            CLAIMED_REAPS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(id.0);
        } else if CLAIMED_REAPS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&id.0)
        {
            return;
        }
    }
    REACHED_REAPS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(id.0);
    while held() {
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Pids whose hold in [`HELD_REAPS`] only the first thread to reach it keeps.
#[cfg(test)]
static ONCE_REAPS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Pids whose [`ONCE_REAPS`] hold a thread has claimed: later threads pass.
#[cfg(test)]
static CLAIMED_REAPS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Pids whose next `stop` a unit test pauses after its census, before it
/// signals the child; only the first thread to reach it is paused.
#[cfg(all(test, unix))]
static GATED_STOPS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Pids whose paused `stop` waits in [`gate_stop_before_signal`].
#[cfg(all(test, unix))]
static HELD_STOPS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Pids whose next `SIGKILL` a unit test replaces by a failed `killpg`
/// (`EPERM`), sending nothing: the signal is then not known delivered.
#[cfg(all(test, unix))]
static FAILING_KILLS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Whether the next `SIGKILL` to `id` is made to fail; consumes the entry.
#[cfg(all(test, unix))]
fn take_failing_kill(id: ProcessId) -> bool {
    let mut failing = FAILING_KILLS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    failing
        .iter()
        .position(|armed| *armed == id.0)
        .map(|at| failing.remove(at))
        .is_some()
}

/// Pids whose next `stop` a unit test pauses right after it sent `SIGKILL`
/// (#347), before it polls for the reap; only the first thread to reach it
/// is paused. The window in which another reaper can win.
#[cfg(all(test, unix))]
static GATED_KILLS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Pids whose paused `stop` waits in [`gate_stop_after_sigkill`].
#[cfg(all(test, unix))]
static HELD_KILLS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Pause the first `stop` of an id in [`GATED_KILLS`] until a unit test
/// removes it from [`HELD_KILLS`].
#[cfg(all(test, unix))]
fn gate_stop_after_sigkill(id: ProcessId) {
    let claimed = {
        let mut gated = GATED_KILLS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match gated.iter().position(|armed| *armed == id.0) {
            Some(at) => {
                gated.remove(at);
                HELD_KILLS
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(id.0);
                true
            }
            None => false,
        }
    };
    while claimed
        && HELD_KILLS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&id.0)
    {
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Pause the first `stop` of an id in [`GATED_STOPS`] until a unit test
/// removes it from [`HELD_STOPS`].
#[cfg(all(test, unix))]
fn gate_stop_before_signal(id: ProcessId) {
    let claimed = {
        let mut gated = GATED_STOPS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match gated.iter().position(|armed| *armed == id.0) {
            Some(at) => {
                gated.remove(at);
                HELD_STOPS
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(id.0);
                true
            }
            None => false,
        }
    };
    while claimed
        && HELD_STOPS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&id.0)
    {
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Pids whose next adopting stop parks at the top of a round of
/// `unix::settled_by_sweeper` ([`park_adopter_round`]).
#[cfg(all(test, unix))]
static PARK_ADOPTERS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Pids whose adopting stop is parked now; the test removes the pid to let
/// it go on.
#[cfg(all(test, unix))]
static PARKED_ADOPTERS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Park the first adopting stop of an id in [`PARK_ADOPTERS`], before it
/// reads anything in its round, until a unit test removes the id from
/// [`PARKED_ADOPTERS`]: the window between the reaping stop's end and the
/// adopter's next poll, held open. No lock is held while parked.
#[cfg(all(test, unix))]
fn park_adopter_round(id: ProcessId) {
    let claimed = {
        let mut armed = PARK_ADOPTERS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match armed.iter().position(|pid| *pid == id.0) {
            Some(at) => {
                armed.remove(at);
                PARKED_ADOPTERS
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(id.0);
                true
            }
            None => false,
        }
    };
    while claimed
        && PARKED_ADOPTERS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&id.0)
    {
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// What a unit test does to the census of the `stop` running on a named
/// thread ([`CENSUS_SEAMS`]).
#[cfg(all(test, target_os = "linux"))]
#[derive(Clone, Copy)]
enum CensusSeam {
    /// The census sighted nothing, as one taken after a helper was
    /// reparented.
    Blind,
    /// The census is kept out of the shared store.
    Unshared,
    /// An adopting stop does not sweep its own sightings, so a test can
    /// tell what the sweeping stop covered from what the adopter would.
    Uncovered,
    /// As `Unshared`, and the adopting stop cannot prove its own sightings
    /// gone, without sweeping them.
    Unproven,
    /// The census is `Unavailable` (an entry could not be read), shared.
    Unavailable,
    /// The census walk was left unfinished, shared.
    Unfinished,
    /// As `Unfinished`, kept out of the shared store.
    UnfinishedUnshared,
    /// No effect.
    Normal,
}

/// Thread name to [`CensusSeam`], consulted by `unix::Contribution::share`.
#[cfg(all(test, target_os = "linux"))]
static CENSUS_SEAMS: Mutex<Vec<(String, CensusSeam)>> = Mutex::new(Vec::new());

/// The seam registered for the current thread, if any.
#[cfg(all(test, target_os = "linux"))]
fn census_seam() -> Option<CensusSeam> {
    let name = std::thread::current().name().map(str::to_owned);
    CENSUS_SEAMS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .find(|(thread, _)| Some(thread) == name.as_ref())
        .map(|(_, seam)| *seam)
}

/// What a seam makes of a stop's census: the census to use, whether it
/// stays out of the shared store, and whether its walk counts as unfinished.
#[cfg(all(test, unix))]
fn apply_census_seam(census: Census) -> (Census, bool, bool) {
    #[cfg(target_os = "linux")]
    {
        match census_seam() {
            Some(CensusSeam::Blind) => (Census::Snapshot(Vec::new()), false, false),
            Some(CensusSeam::Unshared | CensusSeam::Unproven) => (census, true, false),
            Some(CensusSeam::Unavailable) => (
                Census::Unavailable(descendants::Unproven::EntryUnreadable),
                false,
                false,
            ),
            Some(CensusSeam::Unfinished) => (census, false, true),
            Some(CensusSeam::UnfinishedUnshared) => (census, true, true),
            _ => (census, false, false),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        (census, false, false)
    }
}

/// Pids whose next `unix::settled` a unit test makes panic, once: a stop
/// that unwinds in its sweep.
#[cfg(all(test, unix))]
static PANICKING_SWEEPS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Every pid `unix::settled` swept, in order, so a test can count sweeps.
#[cfg(all(test, unix))]
static SWEEP_CALLS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Pids whose census walk a unit test makes panic, so a failed census task
/// can be exercised.
#[cfg(test)]
static FAILING_CENSUSES: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Pids whose self-exit reaper task has ended (its [`ClaimRelease`] has
/// dropped), so a unit test can wait for that end instead of sleeping.
#[cfg(test)]
static ENDED_REAPERS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Whether the reaper of `id` has ended ([`ENDED_REAPERS`]).
#[cfg(all(test, target_os = "linux"))]
fn reaper_ended(id: ProcessId) -> bool {
    ENDED_REAPERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .contains(&id.0)
}

/// Forget earlier ends recorded for `id`: a pid recycled from an earlier
/// test's child must not read as this run's reaper having ended.
#[cfg(all(test, target_os = "linux"))]
fn forget_reaper_end(id: ProcessId) {
    ENDED_REAPERS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .retain(|pid| *pid != id.0);
}

/// An entry of one of the test hook tables above, keyed by pid. This and
/// the registration below are gated like their only users, the Unix-only
/// `self_exit_tests` (and `reaper_ended` like its Linux-only tests), so no
/// other target builds them as dead code.
#[cfg(all(test, unix))]
trait HookEntry {
    fn pid(&self) -> u32;
}

#[cfg(all(test, unix))]
impl HookEntry for u32 {
    fn pid(&self) -> u32 {
        *self
    }
}

#[cfg(all(test, unix))]
impl HookEntry for (u32, Duration) {
    fn pid(&self) -> u32 {
        self.0
    }
}

/// A unit test's entry in a hook table, removed when it drops. The tables
/// are shared by every test in the process and pids are recycled, so an
/// entry left behind could reach a later test's child.
#[cfg(all(test, unix))]
#[must_use = "dropping the registration removes the hook at once"]
struct HookRegistration<T: HookEntry + 'static> {
    table: &'static Mutex<Vec<T>>,
    pid: u32,
}

/// Register `entry` in `table` for as long as the returned guard lives.
#[cfg(all(test, unix))]
fn register_hook<T: HookEntry>(table: &'static Mutex<Vec<T>>, entry: T) -> HookRegistration<T> {
    let pid = entry.pid();
    table
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(entry);
    HookRegistration { table, pid }
}

#[cfg(all(test, unix))]
impl<T: HookEntry> Drop for HookRegistration<T> {
    fn drop(&mut self) {
        // Poison-tolerant: a test's panic must not hide its own failure.
        self.table
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|entry| entry.pid() != self.pid);
    }
}

/// What one [`SelfExitReaper::try_reap`] concluded.
enum ReapAttempt {
    /// Still running (or a `stop` owns it): ask again later.
    Pending,
    /// This call reaped the child with this reap-derived state; the guard
    /// keeps the id settling until the verdict is recorded.
    Reaped(ProcessTerminalState, SettlingGuard),
    /// `stop` or `observe` reaped it; they record its state.
    ReapedElsewhere,
    /// Nothing left to poll for.
    Finished,
}

/// The bookkeeping this supervisor holds for one spawned process.
///
/// A child is evicted to `Terminal` the moment it is confirmed reaped (in
/// `stop`, or when `observe` notices exit via `try_wait`), and its `Child`
/// handle is dropped at that point. This is what makes a second `stop` (or
/// `observe`) call on the same id safe: once `Terminal`, neither ever
/// touches the OS with `id`'s pid/pgid again, so there is no way to
/// re-signal a process id the OS has since recycled for something else.
/// Every other outcome (a signal error, or a deadline elapsing without a
/// confirmed reap) reports `OrphanRiskUncertain` to the caller but leaves
/// the entry `Running`: the `Child` handle is still live and unreaped, so
/// the OS cannot yet have recycled its pid.
enum Tracked {
    /// A live child, not yet confirmed reaped. Boxed: `Child` is
    /// significantly larger on Windows than the `Terminal` variant, and
    /// boxing keeps every `Tracked` entry (including the far more common
    /// eventual `Terminal` one) at the smaller size instead of every entry
    /// paying for the largest variant. With it, the child's start time as
    /// read right after spawn ([`ChildStart`]), the census its self-exit
    /// reaper keeps ([`RecordedCensus`]), and its pseudo-terminal pair,
    /// kept until the reap drops this variant ([`KeptMaster`]).
    Running(
        Box<Child>,
        ChildStart,
        RecordedCensus,
        #[cfg_attr(
            unix,
            expect(dead_code, reason = "held for its drop at reap, never read")
        )]
        KeptMaster,
        // The child's Job Object on Windows (`()` elsewhere): read by `stop`
        // and the reap, and closing it with the entry kills the tree.
        Contained,
    ),
    /// Confirmed terminal: the `Child` handle has been dropped, and this
    /// state is returned directly to any later `stop`/`observe` call.
    Terminal(ProcessTerminalState),
}

/// The census of a running child's descendants as of the last walk its
/// self-exit reaper folded in, shared with `stop` as soon as that walk is
/// folded (`refresh_census`): a Stop that lands after the child exited,
/// before the reaper reaped it, folds it in, since its own walk of the
/// zombie child can link no descendant (#199), after it has waited for a
/// refresh still in flight, for at most `ReapPacing::in_flight_wait`: past
/// that bound the Stop reports orphan-risk/uncertain. `None` until the spawn
/// census. Held by the child's entry in `children`, so a pid recycled for a
/// later child never reads an earlier child's census.
type RecordedCensus = Arc<Recorded>;

/// The census shared with `stop` ([`RecordedCensus`]), and whether a census
/// refresh of the same child is in flight: a refresh publishes its census
/// only once its walk ends, so a Stop that finds the child exited reads it
/// only after that, for at most the in-flight wait
/// ([`Recorded::census_after_refresh`]).
///
/// Lock order: `refreshing` and `census` are never held together, and
/// nothing is awaited while the table `children` is held.
#[derive(Default)]
struct Recorded {
    /// Set by a `stop` just before it sends `SIGKILL` after its deadline
    /// (#347), under no lock, and read by whoever reaps the child -- that
    /// stop's own poll, a concurrent stop's graceful poll, the self-exit
    /// reaper or `observe` -- so the reap-derived state is `Killed`, not the
    /// bare signal exit. Held by the child's entry like the census, so it
    /// ends with the run and a pid recycled for a later child starts with a
    /// fresh, unset flag.
    ///
    /// A count of the stops that marked it and not (yet) took the mark
    /// back, so a stop whose own signal failed can only withdraw its own
    /// mark, never one another stop's delivered kill left.
    kill_marks: std::sync::atomic::AtomicUsize,
    census: Mutex<Option<Census>>,
    /// Every descendant a walk of this child once proved, kept apart from
    /// the census's verdict, for the shutdown alone ([`descendants::Known`]).
    #[cfg(target_os = "linux")]
    known: Mutex<descendants::Known>,
    /// How many refreshes of this child are in flight ([`Refreshing`]).
    refreshing: Mutex<usize>,
    /// Notified whenever a refresh ends, however it ends.
    idle: std::sync::Condvar,
}

/// A refresh of a child's census in flight, until dropped: when the task
/// ends (it returned, it panicked, or the runtime dropped it) it wakes the
/// Stop that waits for it, after its walk's census was recorded.
struct Refreshing(RecordedCensus);

impl Recorded {
    /// Record that `SIGKILL` is about to be sent to this child by a stop
    /// that escalated after its deadline (#347); [`Self::clear_kill_sent`]
    /// takes it back when the signal was not delivered.
    #[cfg_attr(not(unix), allow(dead_code, reason = "only `unix::stop` escalates"))]
    fn set_kill_sent(&self) {
        self.kill_marks
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// Take back this stop's own [`Self::set_kill_sent`]: its signal is not
    /// known delivered. Another stop's mark stays.
    #[cfg_attr(not(unix), allow(dead_code, reason = "only `unix::stop` escalates"))]
    fn clear_kill_sent(&self) {
        self.kill_marks
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }

    /// Whether a stop sent `SIGKILL` to this child after its deadline.
    fn kill_sent(&self) -> bool {
        self.kill_marks.load(std::sync::atomic::Ordering::SeqCst) > 0
    }

    /// Mark a refresh as in flight, before its task is queued.
    fn begin_refresh(self: &Arc<Self>) -> Refreshing {
        *lock_recovery::lock(&self.refreshing, "recorded_refreshing") += 1;
        Refreshing(Arc::clone(self))
    }

    /// The shared census, once no refresh is in flight, or `wait` after
    /// this call at the latest. `true` when no refresh was left in flight:
    /// `false` means the census may lack what that walk would have sighted.
    #[cfg_attr(not(unix), allow(dead_code, reason = "only `unix::stop` waits"))]
    fn census_after_refresh(&self, wait: Duration) -> (Option<Census>, bool) {
        let until = std::time::Instant::now() + wait;
        let mut refreshing = lock_recovery::lock(&self.refreshing, "recorded_refreshing");
        while *refreshing > 0 {
            let left = until.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                break;
            }
            refreshing = self
                .idle
                .wait_timeout(refreshing, left)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        let finished = *refreshing == 0;
        drop(refreshing);
        (
            lock_recovery::lock(&self.census, "recorded_census").clone(),
            finished,
        )
    }
}

impl Drop for Refreshing {
    fn drop(&mut self) {
        // Poison-tolerant: this runs during unwinding as readily as not.
        let mut refreshing = lock_recovery::lock(&self.0.refreshing, "recorded_refreshing");
        *refreshing = refreshing.saturating_sub(1);
        drop(refreshing);
        self.0.idle.notify_all();
    }
}

/// What contains a running child's descendants: its Job Object on Windows,
/// held by the child's entry so that evicting or dropping the entry closes
/// the job and kills whatever is left in it (`KILL_ON_JOB_CLOSE`). Nothing on
/// unix, where the process group the child leads does that job
/// (`unix::stop`).
#[cfg(windows)]
type Contained = job::Job;
/// No job off Windows: the process group contains the child.
#[cfg(not(windows))]
type Contained = ();

/// The containment for a child about to be spawned ([`Contained`]).
#[cfg(windows)]
fn new_contained() -> Result<Contained, SupervisorError> {
    job::Job::new()
        .map_err(|error| SupervisorError::Spawn(format!("could not create a job object: {error}")))
}

/// Nothing to create off Windows.
#[cfg(not(windows))]
#[allow(clippy::unnecessary_wraps)]
const fn new_contained() -> Result<Contained, SupervisorError> {
    Ok(())
}

/// How long a reaped child's job is re-checked before its leftovers are
/// believed: job accounting can lag the exit, and a helper may be winding
/// down. Paid only when the first sample shows members, so a clean exit
/// costs nothing.
#[cfg(windows)]
const LEFTOVERS_GRACE: Duration = Duration::from_millis(200);
/// How often the grace re-samples the job.
#[cfg(windows)]
const LEFTOVERS_POLL: Duration = Duration::from_millis(10);

/// Whether the job of a child that was just reaped still holds a process,
/// terminating those that remain: the child exited by itself, and a
/// descendant outlived it. Such a run is settled orphan-risk/uncertain, as a
/// descendant left running after a self-exit is on unix; the job is
/// terminated here because the entry's eviction to `Terminal` closes it
/// anyway and nothing could then be checked. A job that cannot be queried is
/// treated as not empty. A job marked unproven (the child exited before it
/// could be assigned, `windows::contain`) is uncertain without a sample.
///
/// Members seen at the first sample are re-checked for up to
/// [`LEFTOVERS_GRACE`] before they are believed. The wait runs inside the
/// reap's critical section, under `children`, rather than with the lock
/// released: the reap and the flip to `Terminal` are one atomic step (a
/// `stop` or `observe` must never see the entry between them), and dropping
/// the lock to wait would let another handle evict the entry, closing the
/// job this decision still needs. The price is bounded: 200 ms, only when
/// members were seen, and the readers that need `children` retry.
#[cfg(windows)]
fn contained_leftovers(id: ProcessId, contained: &Contained) -> bool {
    if contained.is_unproven() {
        tracing::warn!(
            pid = id.0,
            "the child exited before it was assigned to its job; orphan-risk/uncertain"
        );
        return true;
    }
    let began = std::time::Instant::now();
    let remaining = loop {
        match contained.active_processes() {
            Ok(0) => return false,
            Ok(_) if began.elapsed() < LEFTOVERS_GRACE => std::thread::sleep(LEFTOVERS_POLL),
            Ok(remaining) => break remaining.to_string(),
            Err(error) => break format!("an unknown number ({error})"),
        }
    };
    tracing::warn!(
        pid = id.0,
        remaining,
        "a self-exited child's job still holds processes; terminating them, orphan-risk/uncertain"
    );
    if let Err(error) = contained.terminate(1) {
        tracing::warn!(pid = id.0, %error, "terminating a self-exited child's job failed");
    }
    true
}

/// Nothing outlives a reaped child unseen off Windows: the process-group
/// census decides that (`self_exit_verdict`).
#[cfg(not(windows))]
#[allow(clippy::trivially_copy_pass_by_ref)]
const fn contained_leftovers(_id: ProcessId, _contained: &Contained) -> bool {
    false
}

/// The reap-derived state of a child that exited with `status`: its exit,
/// unless its job still held a process ([`contained_leftovers`]).
#[cfg_attr(not(windows), allow(clippy::trivially_copy_pass_by_ref))]
fn reaped_state(
    id: ProcessId,
    status: std::process::ExitStatus,
    contained: &Contained,
) -> ProcessTerminalState {
    if contained_leftovers(id, contained) {
        ProcessTerminalState::OrphanRiskUncertain
    } else {
        ProcessTerminalState::Exited {
            code: status.code(),
        }
    }
}

/// [`reaped_state`], except that a child a stop killed after its deadline
/// (`kill_sent`, [`Recorded::set_kill_sent`]) is `Killed`, whoever reaped it
/// (#347): without it the reap sees only the bare signal exit. A child whose
/// job still held a process stays `OrphanRiskUncertain`, as before.
#[cfg_attr(not(windows), allow(clippy::trivially_copy_pass_by_ref))]
fn reaped_or_killed(
    id: ProcessId,
    status: std::process::ExitStatus,
    contained: &Contained,
    kill_sent: bool,
) -> ProcessTerminalState {
    match reaped_state(id, status, contained) {
        ProcessTerminalState::Exited { .. } if kill_sent && ended_by_sigkill(status) => {
            ProcessTerminalState::Killed
        }
        state => state,
    }
}

/// Whether `status` is a death by `SIGKILL`: only that can have been a
/// stop's kill. A numeric exit code, or another signal, proves it was not
/// (the child ended by itself around the deadline), so the reap keeps it.
#[cfg(unix)]
fn ended_by_sigkill(status: std::process::ExitStatus) -> bool {
    use std::os::unix::process::ExitStatusExt;
    status.signal() == Some(nix::sys::signal::Signal::SIGKILL as i32)
}

/// No stop escalates off unix, so nothing is ever a stop's kill.
#[cfg(not(unix))]
fn ended_by_sigkill(_status: std::process::ExitStatus) -> bool {
    false
}

/// A PTY child's pseudo-terminal pair, kept allocated until the child is
/// reaped: a duplicate of the master descriptor, closed only when the
/// child's entry leaves `Tracked::Running`. `None` on the pipe path.
///
/// The reader still closes its own master descriptor at end of input, but
/// on macOS that end comes while the child is still exiting: a session
/// leader's exit closes its descriptors, waits for its terminal's output to
/// drain, and only then revokes that terminal, and the master reaches end
/// of input inside the revoke. Were the pair freed there, another `openpty`
/// could be handed it, and the end of the revoke would leave the new slave
/// dead: that child's `TIOCSCTTY` fails with `EBADF` on a valid descriptor,
/// and its spawn with `Bad file descriptor`. A measurement on macOS CI saw
/// this once in 320 000 launches (PR #250), and never with the pair kept
/// until reap: `waitpid` returns only after the exit has finished the
/// revoke (`tests/pty_master_kept_until_reap.rs`).
///
/// A duplicate rather than another reference to the reader's master, so
/// the terminal entry `send_input` writes through still lapses at end of
/// input exactly as before.
///
/// On Linux this also moves the hang-up that closing the master sends.
/// A child that closes its terminal and keeps running used to be killed by
/// that `SIGHUP` at end of input; it now runs until it exits or is
/// stopped, as it already did on macOS (where its session keeps the
/// terminal open) and as a pipe child that closes its output does.
#[cfg(unix)]
type KeptMaster = Option<std::os::fd::OwnedFd>;
/// No PTY path off unix: nothing to keep.
#[cfg(not(unix))]
type KeptMaster = ();

/// Why [`TokioProcessSupervisor::send_input`] wrote nothing, or not all of
/// it. Its own type rather than a [`SupervisorError`] variant: only this
/// one method returns it, and its callers match it exhaustively.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendInputError {
    /// No process with this id is known to this supervisor (never
    /// spawned, or its retained terminal state already evicted). Nothing
    /// written.
    UnknownProcess,
    /// The process is known but has no live pseudo-terminal: it is
    /// terminal, it was spawned with pipes, its master is already closed,
    /// or this platform has no PTY path. Nothing written.
    Unavailable,
    /// The write failed, made no progress, or did not finish within the
    /// bounded wait (2 s); on timeout nothing more is written afterwards.
    /// Some of the bytes may have reached the terminal.
    WriteFailed,
}

impl std::fmt::Display for SendInputError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let message = match self {
            Self::UnknownProcess => "no such process",
            Self::Unavailable => "the process has no live terminal",
            Self::WriteFailed => "writing to the terminal failed or timed out",
        };
        f.write_str(message)
    }
}

impl std::error::Error for SendInputError {}

/// A `ProcessSupervisor` backed by `tokio::process`, driven from behind a
/// synchronous interface.
///
/// A cheap, `Clone`-able handle over shared state (`Arc<Inner>`), not a
/// value that itself needs an external lock to be shared across threads.
/// The port's `spawn`/`stop`/`observe` methods take `&mut self` (see
/// `omnifrons_app::ProcessSupervisor`), but that requirement is satisfied
/// per-clone: two clones are two independent local values, so two threads
/// each holding their own clone can call `&mut self` methods concurrently
/// without contending on any single call's duration -- the actual shared
/// mutable state (`Inner::children`, `Inner::outputs`) is separately, and
/// far more finely, synchronized inside. This is what lets a caller (the
/// Tauri shell) store the handle in managed state with no outer `Mutex`:
/// wrapping the whole supervisor in one `Mutex` would otherwise serialize
/// every command behind whichever one happened to be running a
/// multi-second `stop` (`tests/concurrent_handles.rs`).
#[derive(Clone)]
pub struct TokioProcessSupervisor {
    inner: Arc<Inner>,
}

/// The state every [`TokioProcessSupervisor`] handle shares a clone of.
///
/// A panic while one of its tables is locked poisons that lock; every
/// later accessor takes the table as the panic left it
/// ([`lock_recovery::lock`], which logs the recovery once and clears the
/// poison flag) instead of panicking in turn, so a running child can still
/// be observed and stopped. Nothing is lost: an entry is
/// only ever updated in place or evicted once terminal, and a settle left
/// half-done shows its child as running until `settle_wait` elapses. The
/// self-exit reaper's `try_reap` recovers the table the same way, so a
/// child that exits by itself still ends its run.
///
/// The actual process I/O this crate needs -- Tokio's SIGCHLD-driven
/// child-exit notification, and the output-capture reader tasks
/// (`docs/spike-log.md` § IPC contract) -- is async. This struct owns a
/// private current-thread [`Runtime`], wrapped in its own [`Arc`] so a
/// dedicated background driver thread (spawned in [`TokioProcessSupervisor::build`])
/// can hold its own clone and actually drive it, independent of `Inner`'s
/// own reference count.
///
/// ## Why a driver thread, not just `enter()`
///
/// Merely `enter()`ing a current-thread runtime around each synchronous
/// call (an earlier implementation) makes the runtime's handle available so
/// `tokio::process::Command` and friends can be constructed, but it does
/// not poll anything: a current-thread runtime's I/O and timer drivers, and
/// every task ever `spawn`ed onto it, only make progress while some thread
/// is inside [`Runtime::block_on`] for that specific runtime (a `Handle`'s
/// own `block_on` does not count -- it "cannot drive IO or timer drivers"
/// on a current-thread runtime "unless another thread is actively calling
/// `Runtime::block_on` on the same runtime", per the Tokio documentation).
/// Without a driver, a reader task spawned to drain a child's stdout would
/// simply never run. The driver thread's sole job is to call
/// `Runtime::block_on` on a future that only resolves when [`Drop`] signals
/// it to (`driver_shutdown`), so the runtime is driven for this
/// supervisor's entire lifetime; `spawn`/`stop`/`observe` still use
/// `enter()` from whichever thread calls them, exactly as before, purely to
/// construct runtime-dependent resources on that thread.
struct Inner {
    runtime: Arc<Runtime>,
    /// `Arc`-shared so the self-exit reaper task ([`SelfExitReaper::run`])
    /// can hold the table without holding `Inner` itself: `Inner`'s `Drop`
    /// joins the driver thread, which a task running on that thread must
    /// never be the one to trigger.
    children: Arc<Mutex<HashMap<ProcessId, Tracked>>>,
    /// The order, oldest first, in which entries in `children` transitioned
    /// to `Tracked::Terminal`. Every id pushed here exactly once, at the
    /// moment of that transition (`record_terminal_order`), and purged when
    /// a new run takes the same pid (`insert_spawned`); consulted only
    /// to decide which entry to evict once [`MAX_RETAINED_TERMINAL_CHILDREN`]
    /// is exceeded.
    terminal_order: Arc<Mutex<VecDeque<ProcessId>>>,
    /// Ids a `stop` call is working on right now. The self-exit reaper
    /// leaves these alone, so the state `stop` proves (`Killed`, or the
    /// settled descendant verdict) is never pre-empted by a bare reap of the
    /// child that `stop` itself just signalled. A second `stop` of an id
    /// registers too (`StoppingGuard::first`).
    stopping: Arc<Mutex<HashSet<ProcessId>>>,
    /// Ids whose `stop` reaped the child and is sweeping its descendants:
    /// the entry is `Tracked::Terminal` with only the reap-derived state
    /// until `unix::record_settled_state` replaces it. Set in the `children`
    /// critical section that writes that `Terminal` (`unix::poll_until_reaped`),
    /// so no one sees the entry without the mark, and cleared where the
    /// settled state is recorded (it then turns `Recorded`, which `observe`
    /// reads as terminal), and removed when the stop ends (`SweepMark`, which
    /// first replaces the reap-derived state by `OrphanRiskUncertain` when
    /// the stop ended without recording, #336). While
    /// it is `Sweeping` `observe` reports the child as running and finalizes
    /// nothing, and a second `stop` waits. A stop that finds the entry
    /// already `Terminal` never sets it. Nested only `children` then
    /// `sweeping`.
    sweeping: SweepingSet,
    /// What each in-flight `stop` of an id recorded, see [`CensusShare`].
    #[cfg(unix)]
    censuses: CensusShare,
    /// Ids whose self-exit reap is done but whose descendant sweep is not.
    /// Their `Tracked::Terminal` carries only the reap-derived state, so
    /// until the settle records the verdict `observe` reports the child as
    /// still running (and finalizes nothing) and `stop` waits.
    settling: Arc<Mutex<HashMap<ProcessId, std::time::Instant>>>,
    /// The live members of a self-exited child's process group, recorded
    /// with its verdict when a descendant still held its output after the
    /// exit grace -- only descendants the census sighted while the child
    /// lived and members read while it was an unreaped zombie, never a
    /// process first seen after the reap. A later `stop`
    /// signals that group only while one of them is provably still in it,
    /// so the group id cannot have been recycled
    /// (`unix::signal_lingering_group`). Never recorded without `/proc`.
    /// Kept no longer than the id's own `children` entry.
    lingering: LingeringGroups,
    /// The group members read while a child that exited on its own was
    /// still an unreaped zombie ([`reap_after_exit_census`]), kept from its
    /// reap until the self-exit reaper has recorded the run's verdict (and
    /// moved the relevant ones into `lingering`), so a shutdown while that
    /// verdict is owed ends them (S18). Bounded like `lingering`.
    exit_members: LingeringGroups,
    /// The census of every child, kept from its registration for as long as
    /// its entry is in `children` (pruned like `lingering`), through the reap
    /// that replaces a `Tracked::Running` entry: the descendants it proved,
    /// detached or reparented ones included ([`descendants::Known`]), which
    /// the shutdown ends by identity while the run is running as `observe`
    /// says, or once it was asked to stop, however and by whom the child was
    /// reaped; never once it ended by itself with its verdict
    /// ([`ShutdownClass`]).
    #[cfg(target_os = "linux")]
    child_censuses: Arc<Mutex<HashMap<ProcessId, RecordedCensus>>>,
    /// The runs a `stop` was asked for while `observe` called them running
    /// (S18, L121): the user's Stop, "Stop and close", and the stop an exit
    /// or a signal starts. Marked when the stop begins and kept whatever it
    /// answered, so the shutdown ends everything proved of them; a Stop of
    /// a run that had already ended by itself never marks it. Pruned like
    /// `lingering` and cleared for a new run on the same pid. Nested only
    /// under `children`.
    #[cfg(target_os = "linux")]
    asked_to_stop: Mutex<HashSet<ProcessId>>,
    /// The self-exit reaper's cadence; only tests use anything but the default.
    reap_pacing: ReapPacing,
    /// The `/proc` walks every child's census refresh shares.
    census_walks: Arc<SharedWalks>,
    /// Per-child output-capture bookkeeping (`output_capture` module),
    /// deliberately a separate table from `children`: it must outlive a
    /// `Tracked` entry's own Running/Terminal transition (`observe`/`stop`
    /// must keep reporting a confirmed reap immediately, not wait on
    /// output capture), and a `subscribe` call must still find a process
    /// that has already gone terminal.
    outputs: OutputTable,
    /// Each PTY run's terminal ([`pty::TerminalEntry`]): a `Weak` master
    /// and the run's write lock, inserted when its reader is attached and
    /// replaced by any later spawn of the same id (a pipe spawn removes
    /// it), so a recycled pid never reaches an earlier child's terminal.
    /// Never a strong reference: the master closes when its reader drops
    /// it. Entries whose master is closed are pruned on every insert, so
    /// the table holds about as many entries as there are open masters.
    ///
    /// Lock order: `children`, then `terminals`, never the reverse
    /// ([`TokioProcessSupervisor::send_input`] holds both;
    /// `attach_output` takes this one alone). Never held across an
    /// `.await`.
    #[cfg(unix)]
    terminals: Mutex<HashMap<ProcessId, pty::TerminalEntry>>,
    /// Set only by [`TokioProcessSupervisor::with_demo_launcher`]; the path
    /// `spawn_harness` execs. No program path or argument vector for a
    /// harness request ever crosses IPC -- this is the one place a real
    /// path lives, fixed at construction (`docs/spike-log.md` § IPC
    /// contract).
    demo_launcher: Option<PathBuf>,
    /// Set once, by the first [`Inner::shut_down`]; from then on
    /// `finish_spawn` refuses before it forks.
    closed: AtomicBool,
    /// Held for the whole of [`Inner::shut_down`], and `true` once it has
    /// run: a call made while another runs waits for it to end.
    shut_down_done: Mutex<bool>,
    /// Tests only: hold a spawn between its fork and its registration,
    /// telling the pid and waiting for the go.
    /// [`SHUTDOWN_FORK_WAIT`]; only tests use another bound.
    shutdown_fork_wait: Duration,
    /// Tests only: hold a spawn after its admission, before its fork.
    #[cfg(test)]
    hold_fork: Mutex<Option<(std::sync::mpsc::Sender<u32>, std::sync::mpsc::Receiver<()>)>>,
    #[cfg(test)]
    hold_registration: Mutex<Option<(std::sync::mpsc::Sender<u32>, std::sync::mpsc::Receiver<()>)>>,
    /// Sending on this tells the driver thread's `block_on` to return.
    /// `None` once [`Inner::shut_down`] has taken it. Touched only there
    /// and at construction; the lock is for a shutdown called through a
    /// shared handle ([`TokioProcessSupervisor::shutdown`]).
    driver_shutdown: Mutex<Option<oneshot::Sender<()>>>,
    /// Joined in `shut_down`, after signalling shutdown, so the driver
    /// thread's own `Arc<Runtime>` clone is guaranteed dropped before this
    /// `Inner`'s other fields (including its own `runtime` clone) are.
    driver_thread: Mutex<Option<std::thread::JoinHandle<()>>>,
}

/// How long [`Inner::shut_down`] waits for a fork in progress to register
/// or end its child (it holds [`SPAWN_LOCK`] until then), and how often it
/// looks.
const SHUTDOWN_FORK_WAIT: Duration = Duration::from_secs(2);
const SHUTDOWN_FORK_POLL: Duration = Duration::from_millis(5);
/// How long [`Inner::shut_down`] waits for the runtime's driver thread.
const DRIVER_JOIN_WAIT: Duration = Duration::from_secs(1);

impl Default for TokioProcessSupervisor {
    fn default() -> Self {
        Self::new()
    }
}

impl TokioProcessSupervisor {
    /// Build a new supervisor with its own private Tokio runtime, driven by
    /// a dedicated background thread for this supervisor's entire lifetime.
    ///
    /// # Panics
    ///
    /// Panics if a current-thread Tokio runtime could not be built (e.g.
    /// the OS refuses to create the runtime's I/O/timer driver), or if the
    /// driver thread could not be spawned.
    #[must_use]
    pub fn new() -> Self {
        Self::build(None)
    }

    /// Build a supervisor exactly like [`Self::new`], additionally
    /// configured to run demo harness requests against the binary at
    /// `path` (the shell passes `tauri::process::current_binary(&env)`;
    /// this crate's own tests pass `env!("CARGO_BIN_EXE_demo-harness")`).
    ///
    /// # Panics
    ///
    /// Panics under the same conditions as [`Self::new`].
    #[must_use]
    pub fn with_demo_launcher(path: PathBuf) -> Self {
        Self::build(Some(path))
    }

    /// Shared construction for [`Self::new`] and [`Self::with_demo_launcher`].
    /// `demo_launcher` must be known up front, before `Inner` is wrapped in
    /// its `Arc`: unlike the pre-handle design, there is no later point at
    /// which a lone, uniquely-owned value could still be mutated in place.
    fn build(demo_launcher: Option<PathBuf>) -> Self {
        Self::build_with(demo_launcher, ReapPacing::DEFAULT)
    }

    fn build_with(demo_launcher: Option<PathBuf>, reap_pacing: ReapPacing) -> Self {
        let runtime = Arc::new(
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("failed to build the process supervisor's Tokio runtime"),
        );

        let (driver_shutdown, shutdown_rx) = oneshot::channel();
        let driver_runtime = Arc::clone(&runtime);
        let driver_thread = std::thread::Builder::new()
            .name("omnifrons-supervisor-driver".to_string())
            .spawn(move || {
                // `Runtime::block_on` (not `Handle::block_on`) is required
                // here: only it actually drives a current-thread runtime's
                // I/O and timer reactors and every task spawned onto it --
                // see `Inner`'s own doc comment.
                driver_runtime.block_on(async move {
                    let _ = shutdown_rx.await;
                });
            })
            .expect("failed to spawn the process supervisor's runtime driver thread");

        Self {
            inner: Arc::new(Inner {
                runtime,
                children: Arc::new(Mutex::new(HashMap::new())),
                terminal_order: Arc::new(Mutex::new(VecDeque::new())),
                stopping: Arc::new(Mutex::new(HashSet::new())),
                sweeping: Mutex::new(HashMap::new()),
                #[cfg(unix)]
                censuses: Mutex::new(HashMap::new()),
                settling: Arc::new(Mutex::new(HashMap::new())),
                lingering: Arc::new(Mutex::new(HashMap::new())),
                #[cfg(target_os = "linux")]
                child_censuses: Arc::default(),
                #[cfg(target_os = "linux")]
                asked_to_stop: Mutex::new(HashSet::new()),
                exit_members: Arc::new(Mutex::new(HashMap::new())),
                reap_pacing,
                census_walks: Arc::default(),
                outputs: Arc::new(Mutex::new(HashMap::new())),
                #[cfg(unix)]
                terminals: Mutex::new(HashMap::new()),
                demo_launcher,
                closed: AtomicBool::new(false),
                shut_down_done: Mutex::new(false),
                shutdown_fork_wait: SHUTDOWN_FORK_WAIT,
                #[cfg(test)]
                hold_fork: Mutex::new(None),
                #[cfg(test)]
                hold_registration: Mutex::new(None),
                driver_shutdown: Mutex::new(Some(driver_shutdown)),
                driver_thread: Mutex::new(Some(driver_thread)),
            }),
        }
    }

    /// Turn a validated [`HarnessRequest`] into a real process, without
    /// ever letting a program path or argument vector cross whatever
    /// boundary produced the request (`docs/spike-log.md` § IPC contract):
    /// the launcher path was already fixed at construction
    /// ([`Self::with_demo_launcher`]), and `kind`/`rate_hz`/`lines` are the
    /// only values this method turns into argv.
    ///
    /// # Errors
    ///
    /// Returns [`SupervisorError::Spawn`] if the underlying process could
    /// not be started.
    ///
    /// # Panics
    ///
    /// Panics if this supervisor was not built via
    /// [`Self::with_demo_launcher`].
    pub fn spawn_harness(
        &mut self,
        request: &HarnessRequest,
    ) -> Result<ProcessId, SupervisorError> {
        let launcher = self.inner.demo_launcher.clone().expect(
            "spawn_harness requires a supervisor built via TokioProcessSupervisor::with_demo_launcher",
        );
        let spec = ProcessSpec::new(launcher.to_string_lossy().into_owned()).with_args([
            demo::kind_arg(&request.kind())
                .expect(
                    "omnifrons_app::HarnessRequest::new rejects HarnessKind::Approved with \
                     InvalidRequest::KindNotDemo, so a HarnessRequest's own kind() is never \
                     Approved here",
                )
                .to_string(),
            request.rate_hz().to_string(),
            request.lines().to_string(),
        ]);
        self.spawn(spec)
    }

    /// Spawn `future` onto this supervisor's runtime, to actually run in
    /// the background on its driver thread.
    ///
    /// Exposed beyond this crate's own use (the output-capture reader
    /// tasks) so the runtime-is-actually-driven property is independently
    /// testable (`tests/runtime_drives_tasks.rs`) without reaching into
    /// this struct's private fields.
    pub fn spawn_on_runtime<F>(&self, future: F) -> JoinHandle<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        self.inner.runtime.spawn(future)
    }
}

impl TokioProcessSupervisor {
    /// Write `input` -- a line followed by `\r`, or a key's fixed bytes
    /// ([`TerminalInput::to_bytes`]) -- to the pseudo-terminal of the live
    /// run `id`, after the typed prompt and never interleaved with it or
    /// with another input to the same run.
    ///
    /// Everything that can be refused is decided here, synchronously, and
    /// nothing is written in any refused case; the write itself runs on
    /// this supervisor's own runtime (the master is registered with its
    /// reactor). The returned future borrows neither `self` nor `input`
    /// and holds no lock of this supervisor, so a caller can drop every
    /// handle and await it elsewhere, on any executor. It resolves to
    /// `Ok(())` only once every byte was written, or with
    /// [`SendInputError::WriteFailed`] when the write failed or did not
    /// finish within the bounded wait (2 s, including waiting for the
    /// prompt or another input to finish); on timeout the write is
    /// abandoned before the error is returned, but some of its bytes may
    /// already sit in the terminal's input queue, where the next input
    /// joins them: nothing can take them back. Dropping the future does
    /// not cancel the write, which stays bounded by the same wait. No
    /// synthetic "stdin write failed" frame is emitted for these writes.
    ///
    /// Inputs to one run never interleave with each other or with the
    /// typed prompt, and none is written before the prompt. Their order is
    /// the order in which their write tasks take the run's write lock, not
    /// the order of the calls: a caller that needs call order awaits each
    /// send before it starts the next (the Agent panel sends one at a
    /// time).
    ///
    /// Whether the run is live is read from this supervisor's own
    /// bookkeeping as it stands (no reap check is made here): a child that
    /// exited but is not reaped yet is still running, and a write to its
    /// terminal either fails or reaches whatever still holds it.
    ///
    /// # Errors
    ///
    /// The future resolves to [`SendInputError::UnknownProcess`] for an id
    /// this supervisor does not know, [`SendInputError::Unavailable`] for a
    /// run that is terminal, has no pseudo-terminal, or whose master is
    /// already closed (always, on a platform without the PTY path), and
    /// [`SendInputError::WriteFailed`] as above.
    pub fn send_input(
        &self,
        id: ProcessId,
        input: &TerminalInput,
    ) -> impl Future<Output = Result<(), SendInputError>> + Send + use<> {
        let started = self.start_input(id, input);
        async move { started?.await.unwrap_or(Err(SendInputError::WriteFailed)) }
    }

    /// [`Self::send_input`]'s synchronous half: every refusal, then the
    /// write spawned onto this supervisor's runtime.
    fn start_input(
        &self,
        id: ProcessId,
        input: &TerminalInput,
    ) -> Result<JoinHandle<Result<(), SendInputError>>, SendInputError> {
        // Lock order: `children`, then `terminals` (see `Inner::terminals`).
        // Both are released before this returns: the write runs elsewhere.
        let children = lock_recovery::lock(&self.inner.children, "children");
        match children.get(&id) {
            None => return Err(SendInputError::UnknownProcess),
            Some(Tracked::Terminal(_)) => return Err(SendInputError::Unavailable),
            Some(Tracked::Running(..)) => {}
        }
        #[cfg(unix)]
        {
            let live = {
                let mut terminals = lock_recovery::lock(&self.inner.terminals, "terminals");
                let live = terminals.get(&id).and_then(pty::TerminalEntry::upgrade);
                if live.is_none() {
                    terminals.remove(&id);
                }
                live
            };
            drop(children);
            let (master, turn) = live.ok_or(SendInputError::Unavailable)?;
            Ok(self.spawn_on_runtime(pty::forward_input(master, turn, input.to_bytes())))
        }
        #[cfg(not(unix))]
        {
            drop(children);
            let _ = input;
            Err(SendInputError::Unavailable)
        }
    }

    /// The ids of every child currently `Running`, each refreshed through
    /// the same reap check [`ProcessSupervisor::observe`] performs, so a
    /// child that exited but was never observed is not reported as running.
    /// Spike slice 5b: the one source the shell's publication surface
    /// consults to stay frozen while a run is live, exactly as
    /// `harness_stop` and `harness_observe` consult this supervisor.
    #[must_use]
    pub fn running_ids(&self) -> Vec<ProcessId> {
        let mut ids: Vec<ProcessId> = lock_recovery::lock(&self.inner.children, "children")
            .keys()
            .copied()
            .collect();
        ids.sort_by_key(|id| id.0);
        ids.into_iter()
            .filter(|id| matches!(self.observe(*id), Some(ProcessStatus::Running)))
            .collect()
    }

    /// How many children [`ProcessSupervisor::observe`] would call running
    /// right now, read from this supervisor's bookkeeping as it stands, with
    /// no reap check and no `/proc` walk (unlike [`Self::running_ids`]), so
    /// the shell can ask it on its main thread before a close (S18): every
    /// child still `Running` (one that exited but is not reaped yet too),
    /// and every reaped child whose descendant sweep a `stop` is still
    /// doing, or whose self-exit verdict is still owed within the settle
    /// wait, as when its leader ended while its workers hold the output.
    #[must_use]
    pub fn live_count(&self) -> usize {
        // `children`, then `settling`, then (after it) `sweeping`: the
        // nestings `observe` uses.
        let children = lock_recovery::lock(&self.inner.children, "children");
        let mut running = Vec::new();
        let mut reaped = Vec::new();
        for (id, tracked) in children.iter() {
            match tracked {
                Tracked::Running(..) => running.push(*id),
                Tracked::Terminal(_) => reaped.push(*id),
            }
        }
        drop(children);
        // A running child counts while `observe` would defer to its reaper
        // ([`reaper_defers`]); past that, only if it has not exited, as
        // `observe` would then find by reaping it. The exit is peeked
        // without reaping (`waitid` with `WNOWAIT`), never a `/proc` walk;
        // where it cannot be peeked the child counts.
        let stall_grace = self.inner.reap_pacing.stall_grace;
        let mut live = running
            .iter()
            .filter(|id| {
                let claim = output_capture::reaper_claim(&self.inner.outputs, **id);
                reaper_defers(claim.as_ref(), stall_grace)
                    || !matches!(peek_exit(**id), ExitCensus::Exited(_))
            })
            .count();
        let children = lock_recovery::lock(&self.inner.children, "children");
        reaped.retain(|id| matches!(children.get(id), Some(Tracked::Terminal(_))));
        let settle_wait = self.inner.reap_pacing.settle_wait;
        let settling = lock_recovery::lock(&self.inner.settling, "settling");
        reaped.retain(|id| {
            let owed = settling
                .get(id)
                .is_some_and(|since| since.elapsed() < settle_wait);
            live += usize::from(owed);
            !owed
        });
        drop(settling);
        let sweeping = lock_recovery::lock(&self.inner.sweeping, "sweeping");
        live += reaped
            .iter()
            .filter(|id| sweeping.get(id) == Some(&SweepPhase::Sweeping))
            .count();
        drop(sweeping);
        drop(children);
        live
    }

    /// What the last handle's `Drop` does, done now through any handle:
    /// refuse every later fork, wait (at most 2 s) for a fork in progress
    /// to register its child, end every child still `Running`
    /// (its process group `SIGKILL`ed and reaped within 200 ms each on
    /// unix, then marked ended; its job terminated on Windows), then stop
    /// the runtime's driver thread (waited for at most 1 s), in that order
    /// ([`Inner`]'s `Drop`). So it takes at most 2 s, plus 200 ms per
    /// running child on unix, plus 1 s. On Linux it also ends, by
    /// identity, what it proved of every run still running as `observe`
    /// says or asked to stop, and never touches what a run that ended by
    /// itself, with its verdict, left running (S18, L121). Once: a call made
    /// while it runs returns when it has ended, and a later call, or the
    /// `Drop`, does nothing. The shell calls it on every exit,
    /// since Tauri ends the process without dropping managed state.
    ///
    /// No terminal `State` frame is sent for the children it ends, and no
    /// output is read afterwards; a caller that wants a run's end recorded
    /// stops it first ([`ProcessSupervisor::stop`]). The handles stay
    /// usable for `observe`, but nothing drives their runtime any more.
    pub fn shutdown(&self) {
        self.inner.shut_down();
    }

    /// `finish_spawn`'s early refusals: once [`Self::shutdown`] has begun,
    /// then the running cap ([`Self::ensure_running_capacity`]). Its last
    /// check is [`Self::lock_for_fork`].
    fn admit(&self) -> Result<(), SupervisorError> {
        if self.inner.closed.load(Ordering::SeqCst) {
            return Err(shut_down_refusal());
        }
        self.ensure_running_capacity()
    }

    /// [`SPAWN_LOCK`] for one fork, refused once a shutdown has begun. The
    /// spawn keeps it until its child is registered or ended
    /// ([`Self::register_or_refuse`]) and `shut_down` takes it after setting
    /// the flag, so no fork is ever half done behind a shutdown: a spawn
    /// that locks after the flag never forks, and one that locked before
    /// is in `children` by the time the kill pass runs.
    fn lock_for_fork(&self) -> Result<MutexGuard<'static, ()>, SupervisorError> {
        #[cfg(test)]
        if let Some((reached, resume)) = &*lock_recovery::lock(&self.inner.hold_fork, "hold") {
            let _ = reached.send(0);
            let _ = resume.recv();
        }
        let guard = spawn_lock();
        if self.inner.closed.load(Ordering::SeqCst) {
            return Err(shut_down_refusal());
        }
        Ok(guard)
    }

    /// Record the child `finish_spawn` just started, still under
    /// [`SPAWN_LOCK`], unless a shutdown has begun: then it kills and reaps
    /// the child itself and refuses. That happens only to a fork that
    /// outlasted the shutdown's wait (an exec stuck on a hung file system);
    /// the flag is read under `children`, which the kill pass holds after
    /// setting it, so the child is in the table that pass walks or ended
    /// here, if the process still runs.
    fn register_or_refuse(&self, id: ProcessId, tracked: Tracked) -> Result<(), SupervisorError> {
        #[cfg(test)]
        if let Some((reached, resume)) =
            &*lock_recovery::lock(&self.inner.hold_registration, "hold")
        {
            let _ = reached.send(id.0);
            let _ = resume.recv();
        }
        let mut order = lock_recovery::lock(&self.inner.terminal_order, "terminal_order");
        let mut children = lock_recovery::lock(&self.inner.children, "children");
        if !self.inner.closed.load(Ordering::SeqCst) {
            order.retain(|queued| *queued != id);
            // The census is kept beside the entry from here, so a reap that
            // replaces the entry does not take what it recorded with it.
            #[cfg(target_os = "linux")]
            let census = match &tracked {
                Tracked::Running(_, _, census, ..) => Some(Arc::clone(census)),
                Tracked::Terminal(_) => None,
            };
            children.insert(id, tracked);
            // A new run on a pid an earlier one had inherits nothing the
            // shutdown reads (`Inner::end_proved`).
            #[cfg(target_os = "linux")]
            {
                lock_recovery::lock(&self.inner.asked_to_stop, "asked_to_stop").remove(&id);
                take_group_record(&self.inner.exit_members, id);
                take_group_record(&self.inner.lingering, id);
            }
            // `children`, then `child_censuses`: pruned like `lingering`.
            #[cfg(target_os = "linux")]
            if let Some(census) = census {
                let mut kept = lock_recovery::lock(&self.inner.child_censuses, "child_censuses");
                kept.retain(|kept, _| children.contains_key(kept));
                kept.insert(id, census);
            }
            return Ok(());
        }
        drop((children, order));
        #[cfg(unix)]
        if let Tracked::Running(mut child, ..) = tracked {
            kill_and_reap(id, &mut child);
        }
        // On Windows dropping the entry closes its job, which ends the child.
        #[cfg(not(unix))]
        drop(tracked);
        Err(shut_down_refusal())
    }

    /// Refuse now, with [`SupervisorError::TooManyProcesses`], if
    /// [`MAX_RUNNING_CHILDREN`] children are already `Running`.
    ///
    /// Called twice on an approved launch: by [`Self::spawn_approved`]
    /// before any transport-specific resource is allocated (so a caller at
    /// the cap is refused before a pseudo-terminal is ever opened, exactly
    /// as the pipe path -- which allocates nothing before
    /// [`Self::finish_spawn`] -- always was), and by `finish_spawn` itself
    /// immediately before the spawn. Neither call holds the `children` lock
    /// through to the insertion, so two concurrent launches can both pass
    /// the check and briefly exceed the cap by one: a pre-existing window,
    /// shared by both transports, and accepted for a bound that exists to
    /// keep bookkeeping finite rather than to be exact.
    fn ensure_running_capacity(&self) -> Result<(), SupervisorError> {
        let children = lock_recovery::lock(&self.inner.children, "children");
        let running_count = children
            .values()
            .filter(|tracked| matches!(tracked, Tracked::Running(..)))
            .count();
        if running_count >= MAX_RUNNING_CHILDREN {
            return Err(SupervisorError::TooManyProcesses);
        }
        Ok(())
    }

    /// Shared tail of [`ProcessSupervisor::spawn`] and [`Self::spawn_approved`]:
    /// given an already-configured `Command` (program, args, and any
    /// platform-specific process-group setup already applied by the
    /// caller), enforce the running-process cap, pipe stdout/stderr for
    /// capture, spawn, and wire this supervisor's own bookkeeping.
    ///
    /// `program_label` is used only for `tracing` text, which carries only
    /// its file name ([`program_log_name`]) -- never the literal argv the
    /// child actually receives, which the caller has already baked into
    /// `command`.
    ///
    /// `env` and the stdio wiring are applied here, centrally, so every
    /// caller ([`ProcessSupervisor::spawn`] and [`Self::spawn_approved`],
    /// on either transport) shares exactly one place that ever actually
    /// sets an environment variable, configures a standard stream, or
    /// groups a child on a real process -- including the secret-shaped
    /// re-check ([`is_secret_shaped`]) on every allowlisted key, a single
    /// choke point regardless of what the caller's own `env` claims
    /// (`docs/spike-log.md` § Slice 3), and, as of spike slice 4, the
    /// branch between piped stdio and a pseudo-terminal ([`StdioPlan`]).
    ///
    /// `prompt`, when `Some`, is delivered on this supervisor's own runtime
    /// so it never blocks the calling thread: written to the child's stdin
    /// then the write end dropped (signalling EOF) under
    /// [`StdioPlan::Pipes`], or typed into the terminal followed by a
    /// carriage return under [`StdioPlan::Pty`]. Either way a write failure
    /// is surfaced as a `stderr` frame
    /// (`output_capture::emit_stdin_write_failed`) rather than silently
    /// swallowed or left to hang. Under `Pipes`, `prompt` must be `Some`
    /// only when its stdin is [`StdinPlan::PipePromptThenClose`] --
    /// [`plan_stdio`] upholds that pairing for every caller.
    ///
    /// `inheritable_fd`, when `Some` (Linux only), is cleared, spawned, then
    /// restored -- even on a failed spawn -- all inside [`SPAWN_LOCK`]. Only
    /// a failing restore, logged as an error, could leave it inheritable.
    fn finish_spawn(
        &mut self,
        mut command: Command,
        program_label: &str,
        env: &EnvPlan,
        stdio: StdioPlan,
        prompt: Option<Vec<u8>>,
        inheritable_fd: Option<&std::fs::File>,
    ) -> Result<ProcessId, SupervisorError> {
        #[cfg(target_os = "linux")]
        use std::os::fd::AsFd as _;
        let _ = inheritable_fd; // read below on Linux only, where one exists

        apply_env(&mut command, env);
        let wiring = configure_stdio(&mut command, stdio)?;

        self.admit()?;

        // Taken before the spawn, so a failure leaves nothing running.
        #[cfg(unix)]
        let kept_master: KeptMaster = match &wiring {
            Wiring::Pty(master) => Some(master.get_ref().try_clone().map_err(|error| {
                SupervisorError::Spawn(format!("could not keep the pty master: {error}"))
            })?),
            Wiring::Pipes => None,
        };
        #[cfg(not(unix))]
        let kept_master: KeptMaster = ();

        // On Windows the job is created before the spawn, so a failure to
        // make one refuses the launch with nothing running.
        #[cfg_attr(not(windows), allow(clippy::let_unit_value))]
        let contained: Contained = new_contained()?;

        // Best-effort safety net: if this supervisor is dropped without an
        // explicit `stop` for this child (a panicking test, an early
        // return), `Drop` below still tries to signal it, but `kill_on_drop`
        // also asks Tokio itself to try killing the direct child should the
        // `Child` handle be dropped some other way. Neither is containment
        // -- see `Drop`'s own doc comment.
        command.kill_on_drop(true);

        // `SPAWN_LOCK` covers the fork, `inheritable_fd`'s flag and the
        // registration: it is released when this returns.
        let _guard = self.lock_for_fork()?;

        #[cfg(target_os = "linux")]
        if let Some(file) = inheritable_fd {
            nix::fcntl::fcntl(
                file.as_fd(),
                nix::fcntl::FcntlArg::F_SETFD(nix::fcntl::FdFlag::empty()),
            )
            .map_err(|error| {
                SupervisorError::Spawn(format!(
                    "close-on-exec clear on sealed memfd failed: {error}"
                ))
            })?;
        }

        #[cfg_attr(not(windows), allow(unused_mut))]
        let mut spawned = command.spawn();

        #[cfg(target_os = "linux")]
        if let Some(file) = inheritable_fd
            && let Err(error) = nix::fcntl::fcntl(
                file.as_fd(),
                nix::fcntl::FcntlArg::F_SETFD(nix::fcntl::FdFlag::FD_CLOEXEC),
            )
        {
            tracing::error!(%error, "close-on-exec restore on sealed memfd failed");
        }
        // The pid is read before anything can reap the child: on Windows,
        // `contain` reaps a child that exited before its job assignment,
        // and Tokio forgets a reaped child's pid.
        let spawned_pid = spawned.as_ref().ok().and_then(tokio::process::Child::id);
        // Assigned to its job at once, still under the lock
        // ([`windows::contain`] documents the window before it).
        #[cfg(windows)]
        let containment = spawned
            .as_mut()
            .ok()
            .map(|child| windows::contain(child, &contained));

        let mut child = spawned.map_err(|error| {
            let program = program_log_name(program_label);
            tracing::warn!(%program, %error, "failed to spawn process");
            SupervisorError::Spawn(error.to_string())
        })?;
        #[cfg(windows)]
        if let Some(Err(error)) = containment {
            return Err(windows::refuse_uncontained(
                &mut child,
                program_label,
                &error,
            ));
        }
        let pid = spawned_pid
            .ok_or_else(|| SupervisorError::Spawn("spawned child reported no pid".to_string()))?;
        let id = ProcessId(pid);
        // Read before anything else can happen to the child: until this
        // supervisor reaps it, its pid is its own.
        let started = read_child_start(id);
        #[cfg(target_os = "linux")]
        if started.is_none() {
            tracing::warn!(
                pid,
                "could not read the child's start time at spawn; its exit census will trust \
                 no member of its process group"
            );
        }

        let (output_state, handles) = output_capture::new_channel(wiring.reader_count());
        let readers_done = handles.readers_done();
        lock_recovery::lock(&self.inner.outputs, "outputs").insert(id, output_state);
        // The self-exit reaper's claim, taken here rather than by its task:
        // the child is not in `children` yet, so no `observe` can reap it
        // ahead of the reaper that owns the verdict.
        let claim = output_capture::claim_reap(&self.inner.outputs, id);
        debug_assert!(claim.is_some(), "a fresh output entry is always claimable");

        // Every reader and writer task is attached before this child is
        // ever inserted into `children`, so no other code path can observe
        // a `Tracked::Running` whose streams have already been taken out
        // from under it.
        self.attach_output(&mut child, wiring, handles, id, prompt);

        // On the PTY path `command` still holds this process's copies of
        // the slave end, and the master only reports EOF once every slave
        // descriptor outside the child is closed, so they are released
        // here -- but only now, with the reader attached. Released before
        // it, on macOS this close blocked for about 600 ms whenever the
        // child had already written and exited, and the child's whole
        // output was gone when it returned
        // (`tests/pty_fast_exit_keeps_output.rs`). On the pipe path this is
        // a no-op.
        drop(command);

        let recorded = RecordedCensus::default();
        self.register_or_refuse(
            id,
            Tracked::Running(
                Box::new(child),
                started,
                Arc::clone(&recorded),
                kept_master,
                contained,
            ),
        )?;

        // From spawn, not from the readers' end: a descendant that inherited
        // the output can keep the readers running long after the child has
        // exited. Spawned only now, with the entry in `children` to poll.
        self.spawn_on_runtime(
            self.reaper(id, readers_done, claim, started, recorded)
                .run(),
        );

        tracing::debug!(program = %program_log_name(program_label), pid, "spawned process");
        Ok(id)
    }

    /// The handles the self-exit reaper needs for `id`, cloned out of
    /// `Inner` so the reaper task never keeps `Inner` itself alive.
    fn reaper(
        &self,
        id: ProcessId,
        readers_done: Arc<tokio::sync::Notify>,
        claim: Option<output_capture::ClaimToken>,
        started: ChildStart,
        recorded: RecordedCensus,
    ) -> SelfExitReaper {
        SelfExitReaper {
            children: Arc::clone(&self.inner.children),
            terminal_order: Arc::clone(&self.inner.terminal_order),
            stopping: Arc::clone(&self.inner.stopping),
            settling: Arc::clone(&self.inner.settling),
            lingering: Arc::clone(&self.inner.lingering),
            exit_members: Arc::clone(&self.inner.exit_members),
            pacing: self.inner.reap_pacing,
            outputs: Arc::clone(&self.inner.outputs),
            readers_done,
            id,
            started,
            walks: Arc::clone(&self.inner.census_walks),
            claim,
            recorded,
        }
    }

    /// Attach the reader task(s) and, when `prompt` is `Some`, the prompt
    /// writer for a freshly spawned `child`, per its [`Wiring`]: two
    /// drains (stdout, stderr) plus a stdin writer under `Pipes`; one drain
    /// on the master plus the prompt typist under `Pty`. Every task runs on
    /// this supervisor's own runtime, never the calling thread, so a slow
    /// or absent reader on the child's side can never block
    /// `spawn`/`spawn_approved` itself. Under `Pty` the run's terminal is
    /// also registered in `Inner::terminals` for
    /// [`Self::send_input`]; under `Pipes` any entry left for this id by an
    /// earlier child is removed.
    ///
    /// `wiring` is consumed on unix (the `Pty` variant moves the master
    /// into its tasks); on a platform without the PTY path it is a
    /// single `Copy`-able variant, hence the scoped allow.
    #[cfg_attr(not(unix), allow(clippy::needless_pass_by_value))]
    fn attach_output(
        &self,
        child: &mut Child,
        wiring: Wiring,
        handles: ReaderHandles,
        id: ProcessId,
        prompt: Option<Vec<u8>>,
    ) {
        match wiring {
            Wiring::Pipes => {
                let stdout = child
                    .stdout
                    .take()
                    .expect("stdout was configured as piped by configure_stdio");
                let stderr = child
                    .stderr
                    .take()
                    .expect("stderr was configured as piped by configure_stdio");
                // A recycled pid must never reach an earlier PTY child's
                // terminal through this id.
                #[cfg(unix)]
                lock_recovery::lock(&self.inner.terminals, "terminals").remove(&id);
                let stderr_handles = handles.clone();
                let stdout_drain = output_capture::drain_stream(
                    stdout,
                    omnifrons_app::OutputStream::Stdout,
                    handles,
                    Arc::clone(&self.inner.outputs),
                    id,
                );
                let stderr_drain = output_capture::drain_stream(
                    stderr,
                    omnifrons_app::OutputStream::Stderr,
                    stderr_handles,
                    Arc::clone(&self.inner.outputs),
                    id,
                );
                self.spawn_on_runtime(stdout_drain);
                self.spawn_on_runtime(stderr_drain);

                if let Some(prompt_bytes) = prompt {
                    let mut stdin_handle = child
                        .stdin
                        .take()
                        .expect("stdin was configured as piped for a Some prompt");
                    let outputs_for_stdin = Arc::clone(&self.inner.outputs);
                    self.spawn_on_runtime(async move {
                        if stdin_handle.write_all(&prompt_bytes).await.is_err() {
                            output_capture::emit_stdin_write_failed(&outputs_for_stdin, id);
                        }
                        // Dropping the write end signals EOF to the child,
                        // regardless of whether the write itself succeeded.
                        drop(stdin_handle);
                    });
                }
            }
            #[cfg(unix)]
            Wiring::Pty(master) => {
                // One reader on the master, labelled `stdout`: a
                // pseudo-terminal has no separate stderr, and the frames
                // keep slice 1's framing (cap, `continued`, CRLF handling)
                // by reusing the same drain.
                let drain = output_capture::drain_stream(
                    pty::MasterReader::new(Arc::clone(&master)),
                    omnifrons_app::OutputStream::Stdout,
                    handles,
                    Arc::clone(&self.inner.outputs),
                    id,
                );
                self.spawn_on_runtime(drain);
                // Registered before the prompt typist is spawned, with its
                // first turn already held for the prompt: an input sent the
                // moment this id is reachable still waits for the prompt.
                let (entry, first_turn) = pty::TerminalEntry::new(&master);
                {
                    let mut terminals = lock_recovery::lock(&self.inner.terminals, "terminals");
                    terminals.retain(|_, entry| entry.is_live());
                    terminals.insert(id, entry);
                }
                if let Some(prompt_bytes) = prompt {
                    self.spawn_on_runtime(pty::type_prompt(
                        master,
                        prompt_bytes,
                        Arc::clone(&self.inner.outputs),
                        id,
                        first_turn,
                    ));
                }
            }
        }
    }

    /// Launch `handle` with no arguments and `stdin` always `/dev/null`
    /// (never the executable's own bytes), after a `LaunchGate` decision
    /// has confirmed it may run (`docs/spike-log.md` § Slice 2).
    /// `display_path` is used only for `tracing`/error text.
    ///
    /// ## `ExecHandle::SealedMemory` (Linux)
    ///
    /// Execs the sealed `memfd` itself via the classic `/proc/self/fd/<n>`
    /// technique (glibc's own `fexecve` falls back to exactly this on
    /// Linux when the direct `execveat` syscall path is unavailable): the
    /// *path string* given to `execve`, `/proc/self/fd/<n>`, is resolved
    /// through `/proc`'s special handling to the exact open file
    /// description fd `<n>` names, not looked up by name in the ordinary
    /// filesystem -- so the content actually read for the exec is exactly
    /// the sealed bytes `omnifrons_app::ExecutableProber::probe` hashed,
    /// regardless of what `display_path` resolves to by the time this
    /// call runs, or ever again afterward (the seal makes further
    /// modification impossible in the first place).
    ///
    /// The memfd was created `MFD_CLOEXEC` (`omnifrons-adapters`'
    /// `fs_prober` doc comment) so it is never inherited by some unrelated
    /// `exec` before this deliberate moment; [`Self::finish_spawn`] clears
    /// that flag under [`SPAWN_LOCK`] for this `spawn` only and restores it
    /// right after, so it *is* inherited across *this* `exec` and, unless
    /// that restore fails, no other -- with no `unsafe`: `nix`'s `fcntl` is
    /// itself safe. A direct-binary target only ever needs the kernel's own
    /// single internal open of `/proc/self/fd/<n>` (performed before the
    /// calling process's old image is replaced), but a *script* target (a
    /// `#!`-interpreted file) does not: the kernel's shebang handling
    /// re-execs the named interpreter, whose own userspace start-up code
    /// re-opens that same `/proc/self/fd/<n>` string a *second* time, as
    /// an ordinary syscall from its own, by then fully-committed process
    /// image -- which only succeeds because the fd survived the first
    /// `execve` inheritably. The fd therefore remains open in the child by
    /// design, for as long as the child process runs -- not a leak.
    ///
    /// `stdin` is always `Stdio::null()`: unlike an earlier version of
    /// this method (which passed the executable itself as `stdin` to
    /// exploit `dup2`'s always-inheritable duplicate, sidestepping the
    /// close-on-exec question a different way), the executable's own
    /// bytes must never be reachable through the child's standard input
    /// (`crates/omnifrons-supervisor/tests/approved_launch.rs`'s
    /// `spawn_approved_never_feeds_the_executable_as_stdin` proves a
    /// fixture reading its own `stdin` observes immediate `EOF`, never the
    /// script's own source).
    ///
    /// ## `ExecHandle::File` (macOS, Windows, or a Linux fallback)
    ///
    /// Spawns by `display_path` directly, dropping `handle` first: no
    /// sealing is available for a plain, unsealed file, so only the
    /// *inode identity* observed while hashing is guaranteed -- nothing
    /// prevents that same inode's content from being modified in place,
    /// or the path from being retargeted, between this call and the
    /// actual `execve`/`CreateProcess` (`docs/spike-log.md` § Slice 2).
    ///
    /// As of the spike slice-3 spike, `plan` additionally supplies the
    /// argument vector (`plan.argv` -- still never anything but a
    /// `HarnessAdapter`'s own fixed template; see
    /// `docs/spike-log.md` § Slice 3), the environment (`plan.env`), the
    /// working directory (`plan.cwd`), and, when `plan.stdin` is
    /// [`StdinPlan::PipePromptThenClose`], the prompt delivered over
    /// stdin then the write end closed. `stdin` is otherwise always
    /// `Stdio::null()` (`plan.stdin` is [`StdinPlan::Null`]) -- never the
    /// executable's own bytes, matching this method's pre-slice-3
    /// behavior exactly for a plan carrying no argv/prompt (an empty argv,
    /// an allowlist environment plan, and `StdinPlan::Null` reproduces the
    /// slice-2 no-argument, `/dev/null`-stdin launch precisely).
    ///
    /// ## `TransportClass::Pty` (spike slice 4, unix only)
    ///
    /// When `plan.transport` is [`TransportClass::Pty`], the child gets one
    /// pseudo-terminal (fixed 80x24) as stdin, stdout, and stderr, runs as
    /// the session leader of that controlling terminal (`setsid` plus
    /// `TIOCSCTTY` in a `pre_exec`, in place of `process_group(0)` -- see
    /// `pty::install_controlling_terminal`), and receives `TERM=dumb`,
    /// `COLUMNS=80`, `LINES=24` set explicitly by this supervisor on top
    /// of `plan.env`; `plan.prompt`, when `Some`, is typed into the
    /// terminal followed by a carriage return, and `plan.stdin` is unused.
    /// Output is captured by one reader on the master, labelled `stdout`
    /// (a terminal has no stderr). Both handle kinds work on this path:
    /// the sealed-memfd exec survives the fork-then-exec `pre_exec`
    /// forces, since `std` never closes inherited descriptors in the
    /// child. On Windows this returns [`SupervisorError::PtyUnsupported`]
    /// before touching the handle or any bookkeeping
    /// (`docs/spike-log.md` § Slice 4).
    ///
    /// # Errors
    ///
    /// Returns [`SupervisorError::Spawn`] if the underlying process could
    /// not be started (including if clearing close-on-exec on a sealed
    /// memfd failed, or a pseudo-terminal could not be opened),
    /// [`SupervisorError::TooManyProcesses`] under the same running-child
    /// cap as [`ProcessSupervisor::spawn`], or
    /// [`SupervisorError::PtyUnsupported`] for a `Pty` plan on a platform
    /// without the PTY path.
    pub fn spawn_approved(
        &mut self,
        handle: omnifrons_app::ExecHandle,
        display_path: PathBuf,
        plan: &LaunchPlan,
    ) -> Result<ProcessId, SupervisorError> {
        let _guard = self.inner.runtime.enter();
        let label = display_path.to_string_lossy().into_owned();
        // Decided before `handle` is touched, in this order: an unsupported
        // transport is refused first, with nothing else consulted; then the
        // running cap, before any transport-specific resource exists (a
        // pseudo-terminal is opened by `plan_stdio` below, and a caller at
        // the cap must never cause that allocation); only then the wiring.
        #[cfg(not(unix))]
        if plan.transport == TransportClass::Pty {
            return Err(SupervisorError::PtyUnsupported);
        }
        self.ensure_running_capacity()?;
        let (stdio, prompt) = plan_stdio(plan)?;

        match handle {
            #[cfg(target_os = "linux")]
            omnifrons_app::ExecHandle::SealedMemory(file) => {
                let fd = {
                    use std::os::fd::AsRawFd as _;
                    file.as_raw_fd()
                };
                let mut command = Command::new(format!("/proc/self/fd/{fd}"));
                command.args(&plan.argv);
                command.current_dir(plan.cwd.path());
                // `Some(&file)` is what lets it become briefly inheritable.
                let result =
                    self.finish_spawn(command, &label, &plan.env, stdio, prompt, Some(&file));
                drop(file);
                result
            }
            omnifrons_app::ExecHandle::File(file) => {
                drop(file);
                let mut command = Command::new(display_path);
                command.args(&plan.argv);
                command.current_dir(plan.cwd.path());
                self.finish_spawn(command, &label, &plan.env, stdio, prompt, None)
            }
        }
    }
}

impl ProcessSupervisor for TokioProcessSupervisor {
    fn spawn(&mut self, spec: ProcessSpec) -> Result<ProcessId, SupervisorError> {
        let _guard = self.inner.runtime.enter();

        let mut command = Command::new(&spec.program);
        command.args(&spec.args);
        if let Some(cwd) = &spec.cwd {
            command.current_dir(cwd);
        }

        self.finish_spawn(
            command,
            &spec.program,
            &spec.env,
            StdioPlan::Pipes(spec.stdin),
            None,
            None,
        )
    }

    fn stop(
        &mut self,
        id: ProcessId,
        deadline: Duration,
    ) -> Result<ProcessTerminalState, SupervisorError> {
        let _guard = self.inner.runtime.enter();
        let stopping = StoppingGuard::new(&self.inner.stopping, id);
        #[cfg(target_os = "linux")]
        self.inner.mark_asked_to_stop(id);
        // With the guard registered no new self-exit reap can start, so a
        // settle in flight is the only one there will be: wait for its
        // verdict instead of reporting (and recording) the bare reap.
        // The check holds `children` (then `settling`, the only nesting of
        // the two): the reaper's `stopping` check, its reap and its
        // `settling` insert are one `children` critical section, so a Stop
        // registered by now finds either the insert already made (and waits
        // for the verdict), or the reaper not yet at its check (which then
        // sees `stopping` and leaves the child to this Stop). Without
        // `children` it could look between the reap and the insert, find
        // nothing owed, and take the bare reap. Neither lock is held across
        // the sleep.
        // A second stop of an id another stop is already sweeping waits the
        // same way, for that stop's settled state: until then the entry
        // holds only the reap-derived one, which this stop would return.
        // Bounded by the same `settle_wait`. The first stop never waits for
        // itself: its own mark is in `stopping` too. The opposite order (a
        // later stop reaps first) is covered after the reap, in
        // `unix::settle_after_reap`: a stop that reaped nothing waits there
        // for the stop that did (#331).
        let waited = std::time::Instant::now();
        while settle_owed(&self.inner.children, &self.inner.settling, id)
            || (!stopping.first && sweep_owed(&self.inner.children, &self.inner.sweeping, id))
        {
            if waited.elapsed() >= self.inner.reap_pacing.settle_wait {
                tracing::warn!(
                    pid = id.0,
                    "settle verdict not recorded in time; stopping anyway"
                );
                break;
            }
            std::thread::sleep(SETTLE_POLL);
        }

        #[cfg(unix)]
        {
            unix::stop(
                &self.inner.children,
                &self.inner.terminal_order,
                (
                    &self.inner.lingering,
                    &self.inner.sweeping,
                    &self.inner.censuses,
                ),
                &self.inner.outputs,
                id,
                deadline,
                (
                    self.inner.reap_pacing.census_bound,
                    self.inner.reap_pacing.in_flight_wait,
                    self.inner.reap_pacing.settle_wait,
                ),
            )
        }
        #[cfg(windows)]
        {
            windows::stop(
                &self.inner.children,
                &self.inner.terminal_order,
                &self.inner.outputs,
                id,
                deadline,
            )
        }
    }

    fn observe(&self, id: ProcessId) -> Option<ProcessStatus> {
        let _guard = self.inner.runtime.enter();
        // Read before `children` is locked. While the self-exit reaper
        // holds this child it alone confirms the reap, so that its
        // descendant census decides the terminal state; `observe` reports
        // `Running` meanwhile. After the child exits, that lasts until the
        // reaper's next poll notices the exit, then while it awaits a census
        // walk still in flight (Linux only, at most `IN_FLIGHT_REFRESH_WAIT`;
        // a walk dropped at that bound makes the verdict orphan-risk/uncertain),
        // then while a reader still holds the output, then for the verdict's
        // census walk. With `ReapPacing::DEFAULT` (whose values are quoted
        // here) that is at most `idle_poll`, 2 s (`slow_poll`, 250 ms, or less
        // within a minute of the spawn or of the output closing), plus 1 s for
        // the walk in flight, plus `exit_grace`, 2 s, plus the verdict's walk:
        // about 5 s
        // (`observe_turns_terminal_within_a_poll_and_the_grace_of_a_self_exit`).
        // Two caps hold whatever the reaper does. Before the reap the
        // deferral ends once its last poll (its claim, before the first) is
        // older than `stall_grace` (6 s), or at once when its task ends
        // (`ClaimRelease`), and `observe` then confirms the reap itself;
        // after the reap `observe` takes the settle over past `settle_wait`
        // (5 s).
        let claim = output_capture::reaper_claim(&self.inner.outputs, id);
        let reaper_active = match &claim {
            claim if reaper_defers(claim.as_ref(), self.inner.reap_pacing.stall_grace) => true,
            Some(claim) => {
                if output_capture::note_deferral_expired(&self.inner.outputs, id) {
                    tracing::warn!(
                        pid = id.0,
                        claimed_ago = ?claim.claimed_at.elapsed(),
                        polls = claim.polls,
                        last_poll_ago = ?claim.last_poll_at.map(|at| at.elapsed()),
                        "self-exit reaper stopped polling; observing the child directly"
                    );
                }
                false
            }
            None => false,
        };
        let claimed = claim.is_some();
        // A child `observe` may reap is reaped like the reaper's: only after
        // its exit-time census, taken before `children` is locked (it may
        // walk `/proc`) and only for a child still running here.
        // Its own statement, so the lock is released before the census.
        let mut exit = running_start(&self.inner.children, id)
            .filter(|_| !reaper_active)
            .map(|started| take_exit_census(id, started));
        let mut children = lock_recovery::lock(&self.inner.children, "children");
        let tracked = children.get_mut(&id)?;
        let mut just_became_terminal = false;
        let mut trusted = Vec::new();
        let result = match tracked {
            // The self-exit reaper reaped it but has not recorded its
            // settled verdict: report the child as still running and
            // finalize nothing with the reap-derived state.
            // Past `settle_wait` `observe` takes the settle over: it drops the
            // id from `settling` inside this `children` critical section, so
            // the reaper's late verdict is discarded and one child never shows
            // two terminal states. `children` may nest `settling`, not back.
            // Likewise while the `stop` that reaped it sweeps its descendants
            // (`Inner::sweeping`): the entry carries the reap-derived state
            // until the stop records its settled one, and the stop alone
            // sends the one `State` frame. The mark is cleared before that
            // state is recorded and whenever the stop ends, so this never
            // outlasts it; `children` then `sweeping`, and not back.
            Tracked::Terminal(_)
                if lock_recovery::lock(&self.inner.sweeping, "sweeping").get(&id)
                    == Some(&SweepPhase::Sweeping) =>
            {
                Some(ProcessStatus::Running)
            }
            Tracked::Terminal(state) => {
                let mut settling = lock_recovery::lock(&self.inner.settling, "settling");
                match settling.get(&id).map(std::time::Instant::elapsed) {
                    Some(waited) if waited < self.inner.reap_pacing.settle_wait => {
                        Some(ProcessStatus::Running)
                    }
                    Some(waited) => {
                        settling.remove(&id);
                        tracing::warn!(
                            pid = id.0,
                            waited = ?waited,
                            "settle verdict not recorded within the settle wait; \
                             reporting the reap-derived state"
                        );
                        Some(ProcessStatus::Terminal(*state))
                    }
                    None => Some(ProcessStatus::Terminal(*state)),
                }
            }
            Tracked::Running(..) if reaper_active => Some(ProcessStatus::Running),
            // Without a census taken above, nothing is reaped.
            Tracked::Running(child, _, kept, .., contained) => {
                match reap_after_exit_census(child, exit.take().unwrap_or(ExitCensus::Running)) {
                    Ok(Some((status, members))) => {
                        let state = reaped_or_killed(id, status, contained, kept.kill_sent());
                        // Confirmed reaped: evict now, so nothing ever touches
                        // this pid/pgid again.
                        *tracked = Tracked::Terminal(state);
                        just_became_terminal = true;
                        trusted = members;
                        if claimed {
                            tracing::warn!(
                                pid = id.0,
                                "observe reaped a child the self-exit reaper had claimed"
                            );
                        }
                        Some(ProcessStatus::Terminal(state))
                    }
                    Ok(None) => Some(ProcessStatus::Running),
                    // The OS could not answer whether the child is still
                    // running -- not a confirmed reap, so the entry stays
                    // `Running` (its pid cannot yet have been recycled).
                    // Descendants (and the child itself) are then unproven
                    // stopped rather than provably running or exited.
                    Err(_) => Some(ProcessStatus::Terminal(
                        ProcessTerminalState::OrphanRiskUncertain,
                    )),
                }
            }
        };
        keep_group_record(&self.inner.exit_members, &children, id, trusted);
        drop(children);

        // Recorded only on the transition itself (not on a later `observe`
        // of an already-`Terminal` entry), so `Inner::terminal_order` holds
        // each id at most once -- see `record_terminal_order`'s own doc
        // comment on why this must run with `children` already unlocked.
        if just_became_terminal {
            record_terminal_order(&self.inner.children, &self.inner.terminal_order, id);
        }

        // Output capture's own finalize is independent of, and must never
        // gate, this port's own reap reporting above -- see
        // `output_capture`'s doc comment.
        if let Some(ProcessStatus::Terminal(state)) = result {
            output_capture::record_confirmed_state(&self.inner.outputs, id, state);
        }

        result
    }
}

impl ProcessOutput for TokioProcessSupervisor {
    fn subscribe(
        &mut self,
        id: ProcessId,
    ) -> Result<std::sync::mpsc::Receiver<omnifrons_app::OutputFrame>, SupervisorError> {
        output_capture::take_receiver(&self.inner.outputs, id)
    }
}

/// `SIGKILL` the process group of `id` and reap `child` within
/// [`DROP_REAP_BUDGET`]: the shutdown's kill pass, and a spawn that
/// registers after the shutdown began ([`TokioProcessSupervisor::register_or_refuse`]).
///
/// Returns whether the child was reaped.
#[cfg(unix)]
fn kill_and_reap(id: ProcessId, child: &mut Child) -> bool {
    let Ok(raw_pid) = i32::try_from(id.0) else {
        return false;
    };
    let pid = nix::unistd::Pid::from_raw(raw_pid);
    if let Err(error) = nix::sys::signal::killpg(pid, nix::sys::signal::Signal::SIGKILL) {
        tracing::warn!(pid = id.0, %error, "best-effort SIGKILL on supervisor drop failed");
    }
    // Bounded best-effort reap: a killed child normally dies within
    // milliseconds, so give it a short window rather than blocking drop
    // indefinitely. Through the `Child` itself, never a raw `waitpid` behind
    // its back: a `Child` that does not know it was reaped still sends
    // `SIGKILL` to that pid when it is dropped (`kill_on_drop`), and by then
    // the OS may have given the pid to something else.
    match unix::reap_within(DROP_REAP_BUDGET, DROP_REAP_POLL, || child.try_wait()) {
        unix::BoundedReap::Reaped => return true,
        unix::BoundedReap::GaveUp => tracing::warn!(
            pid = id.0,
            budget = ?DROP_REAP_BUDGET,
            "child not reapable within the drop window; left un-reaped"
        ),
        unix::BoundedReap::Failed(kind) => tracing::warn!(
            pid = id.0,
            ?kind,
            "reaping a child on supervisor drop failed; left un-reaped"
        ),
    }
    false
}

/// The refusal of a spawn once a shutdown has begun.
fn shut_down_refusal() -> SupervisorError {
    SupervisorError::Spawn("the process supervisor has shut down".to_string())
}

/// How long [`Inner`]'s `Drop` gives each killed child to become reapable.
#[cfg(unix)]
const DROP_REAP_BUDGET: std::time::Duration = std::time::Duration::from_millis(200);
/// How often it asks in the meantime.
#[cfg(unix)]
const DROP_REAP_POLL: std::time::Duration = std::time::Duration::from_millis(5);

impl Drop for Inner {
    /// Best-effort cleanup, not containment: runs only once the *last*
    /// [`TokioProcessSupervisor`] handle sharing this `Inner` is dropped
    /// (`Arc`'s own contract). If that happens without a prior `stop` for
    /// every child spawned through any handle (e.g. a panicking test, or an
    /// early return), send SIGKILL to the process group of every entry
    /// still `Running` on unix, so a bug elsewhere in this process does not
    /// silently orphan a live descendant. Errors are swallowed except for a
    /// `warn`: there is no caller left to report them to, and this runs
    /// during unwinding as readily as during a normal drop, where panicking
    /// would abort the process.
    ///
    /// Also makes a short, bounded best-effort attempt to reap each child it
    /// kills, so a killed child does not become a zombie nobody ever
    /// collects. The reap goes through the `Child` itself (`try_wait`), never
    /// a raw `waitpid` behind its back: Tokio's `Child` disarms its own
    /// `kill_on_drop` only when it is the one that learns of the exit, and a
    /// `Child` left believing its process is alive sends `SIGKILL` to that
    /// pid when it is dropped moments later -- a pid the OS may by then have
    /// given to something else. If the bounded wait gives up, this logs it
    /// and leaves a zombie rather than blocking drop indefinitely --
    /// acceptable, since this is best effort, not containment. That `Child`
    /// still knows its process is un-reaped, so its own drop signals a pid
    /// that is still its own.
    ///
    /// On Windows this terminates the job of every entry still `Running`
    /// (`windows::terminate_all`), killing each child with whatever it
    /// spawned. That is no more than what dropping the entries does next
    /// (`KILL_ON_JOB_CLOSE` closes each job with its entry, and the OS closes
    /// them if the process itself crashes), done here first so the readers
    /// the driver thread still runs see the pipes end before it is stopped.
    ///
    /// ## Order: kill and reap *before* stopping the driver thread
    ///
    /// The kill-and-reap loop below runs first, while the driver thread (and
    /// therefore every output-capture reader task) is still alive and still
    /// draining every child's master/pipes; only afterward does this signal
    /// the driver thread to stop and join it. This order is required, not
    /// incidental: on macOS, a child that is a session leader with a
    /// controlling terminal -- which is how this crate spawns every PTY
    /// child -- cannot finish exiting while its pty output is unread, and is
    /// therefore not reapable, not even after SIGKILL, until its master is
    /// drained or closed (measured in `tests/pty_exit_drain_probe.rs`; on
    /// Linux the same child reaps in milliseconds regardless, so this is
    /// invisible there). Stopping the reader tasks before killing -- the
    /// previous order -- stops that draining exactly when the kill needs it
    /// most, so the bounded reap below gave up on macOS for any child that
    /// still had unread output at the moment of the kill
    /// (`tests/drop_reaps_flooding_pty_child.rs` pins this). With the
    /// readers still running, a killed PTY child's pending output keeps
    /// draining, its exit completes, and the bounded reap below collects it
    /// exactly as it already does on Linux.
    ///
    /// Joining the driver thread still happens before this function
    /// returns, matching [`Inner`]'s own doc comment that the runtime is
    /// guaranteed shut down by then -- it is simply the last thing this does
    /// rather than the first.
    ///
    /// One case stays unfixed even with this order: if a child's reader has
    /// already ended while something else still holds its master open,
    /// nothing drains it, and the bounded reap below can still give up on
    /// macOS. Best effort, not containment.
    ///
    /// The work itself is [`Inner::shut_down`], which
    /// [`TokioProcessSupervisor::shutdown`] also runs through a live handle;
    /// whichever comes first does it, once.
    fn drop(&mut self) {
        self.shut_down();
    }
}

impl Inner {
    /// Mark `id` asked to stop ([`Inner::asked_to_stop`]) if `observe`
    /// calls it running now; a run that already ended by itself, with its
    /// verdict, is left unmarked whatever the stop then does.
    #[cfg(target_os = "linux")]
    fn mark_asked_to_stop(&self, id: ProcessId) {
        let children = lock_recovery::lock(&self.children, "children");
        if self.class_of(&children, id) == Some(ShutdownClass::Running) {
            let mut asked = lock_recovery::lock(&self.asked_to_stop, "asked_to_stop");
            asked.retain(|kept| children.contains_key(kept));
            asked.insert(id);
        }
    }

    /// What the shutdown does with `id`'s processes, read from the tables
    /// `observe` answers from, `children` held by the caller: `settling`,
    /// then `sweeping`, then `asked_to_stop`, each alone under it.
    #[cfg(target_os = "linux")]
    fn class_of(
        &self,
        children: &HashMap<ProcessId, Tracked>,
        id: ProcessId,
    ) -> Option<ShutdownClass> {
        let unreaped = matches!(children.get(&id)?, Tracked::Running(..));
        let settling_for = lock_recovery::lock(&self.settling, "settling")
            .get(&id)
            .map(std::time::Instant::elapsed);
        let sweeping =
            lock_recovery::lock(&self.sweeping, "sweeping").get(&id) == Some(&SweepPhase::Sweeping);
        let asked = lock_recovery::lock(&self.asked_to_stop, "asked_to_stop").contains(&id);
        Some(shutdown_class(
            unreaped,
            settling_for,
            sweeping,
            asked,
            self.reap_pacing.settle_wait,
        ))
    }

    /// The shutdown's one decision (S18, L121), `children` held by the
    /// caller for the whole of it: which runs it ends (running as
    /// `observe` says, or asked to stop) and every identity proved of them
    /// that these tables hold -- what their census walks proved
    /// ([`Inner::child_censuses`]), the group members read at their exit
    /// ([`Inner::exit_members`]) and those a verdict kept lingering. A
    /// verdict recorded after this returns changes nothing: the run was
    /// running when decided, and is ended. A run that ended by itself and
    /// has its verdict is not read at all.
    #[cfg(target_os = "linux")]
    fn proved_of_runs_to_end(
        &self,
        children: &HashMap<ProcessId, Tracked>,
    ) -> (Vec<ProcessId>, Vec<descendants::Identity>) {
        let ids: Vec<ProcessId> = children
            .keys()
            .copied()
            .filter(|id| {
                matches!(
                    self.class_of(children, *id),
                    Some(ShutdownClass::Running | ShutdownClass::AskedToStop)
                )
            })
            .collect();
        let mut proved = Vec::new();
        let kept = lock_recovery::lock(&self.child_censuses, "child_censuses");
        for id in &ids {
            if let Some(census) = kept.get(id) {
                proved.extend_from_slice(
                    lock_recovery::lock(&census.known, "recorded_known").identities(),
                );
            }
        }
        drop(kept);
        for records in [&self.exit_members, &self.lingering] {
            let records = lock_recovery::lock(records, "group_records");
            for id in &ids {
                proved.extend(records.get(id).into_iter().flatten().copied());
            }
        }
        (ids, proved)
    }

    /// `SIGKILL` what [`Self::proved_of_runs_to_end`] found, with the census
    /// of each `stop` of those runs still in flight (`censuses`, taken alone
    /// once `children` is released), by identity: pid and start time, each
    /// re-read right before its own signal, never by a group number. What no
    /// walk proved is not reached.
    #[cfg(target_os = "linux")]
    fn end_proved(&self, (ids, mut proved): (Vec<ProcessId>, Vec<descendants::Identity>)) {
        let censuses = lock_recovery::lock(&self.censuses, "censuses");
        for id in &ids {
            for census in censuses.get(id).into_iter().flatten() {
                proved.extend_from_slice(census.1.identities());
            }
        }
        drop(censuses);
        let mut unique: Vec<descendants::Identity> = Vec::with_capacity(proved.len());
        for identity in proved {
            if !unique.contains(&identity) {
                unique.push(identity);
            }
        }
        let signalled = descendants::kill_recorded(&unique);
        if signalled > 0 {
            tracing::warn!(
                signalled,
                "shutdown killed proved descendants still running"
            );
        }
    }

    /// [`Inner`]'s `Drop`, callable through a shared handle: first refuse
    /// every later fork and wait, bounded by `shutdown_fork_wait`, for a
    /// fork in progress to register its child, then the kill-and-reap, then
    /// the driver thread. Once: a call made while it runs returns only when it has
    /// ended, and a later one does nothing.
    fn shut_down(&self) {
        let mut done = lock_recovery::lock(&self.shut_down_done, "shut_down_done");
        if *done {
            return;
        }
        self.closed.store(true, Ordering::SeqCst);
        // A fork holds `SPAWN_LOCK` until its child is registered or ended
        // (`TokioProcessSupervisor::lock_for_fork`); once this takes it, no
        // fork is half done and every later one is refused.
        let waited = std::time::Instant::now();
        loop {
            match SPAWN_LOCK.try_lock() {
                Ok(_) | Err(std::sync::TryLockError::Poisoned(_)) => break,
                Err(std::sync::TryLockError::WouldBlock) => {}
            }
            if waited.elapsed() >= self.shutdown_fork_wait {
                tracing::error!(
                    waited = ?self.shutdown_fork_wait,
                    "a fork is still in progress after the shutdown's wait; if the process \
                     exits before it registers, its child may outlive it"
                );
                break;
            }
            std::thread::sleep(SHUTDOWN_FORK_POLL);
        }

        #[cfg(unix)]
        {
            let mut children = lock_recovery::lock(&self.children, "children");
            // Decided once, under `children`, before anything is killed.
            #[cfg(target_os = "linux")]
            let proved = self.proved_of_runs_to_end(&children);
            for (id, tracked) in children.iter_mut() {
                // A reaped child is marked ended, so `live_count` stops
                // counting it; one left un-reaped stays `Running`.
                if let Tracked::Running(child, ..) = tracked
                    && kill_and_reap(*id, child)
                {
                    *tracked = Tracked::Terminal(ProcessTerminalState::Killed);
                }
            }
            drop(children);
            #[cfg(target_os = "linux")]
            self.end_proved(proved);
        }

        #[cfg(windows)]
        windows::terminate_all(&self.children);

        if let Some(shutdown) = lock_recovery::lock(&self.driver_shutdown, "driver_shutdown").take()
        {
            // The driver thread's receiver can only already be gone if the
            // driver thread itself already exited (e.g. it panicked); a
            // send error here is not actionable beyond skipping the join.
            let _ = shutdown.send(());
        }
        // Joined within `DRIVER_JOIN_WAIT`: a driver stuck in a task that
        // never yields is left running rather than holding up the exit.
        let driver_thread = lock_recovery::lock(&self.driver_thread, "driver_thread").take();
        let waited = std::time::Instant::now();
        while driver_thread
            .as_ref()
            .is_some_and(|thread| !thread.is_finished())
            && waited.elapsed() < DRIVER_JOIN_WAIT
        {
            std::thread::sleep(SHUTDOWN_FORK_POLL);
        }
        if driver_thread
            .as_ref()
            .is_some_and(|thread| !thread.is_finished())
        {
            tracing::error!(
                waited = ?DRIVER_JOIN_WAIT,
                "the process supervisor's runtime driver thread did not stop; left running"
            );
        } else if let Some(driver_thread) = driver_thread
            && let Err(panic_payload) = driver_thread.join()
        {
            // `Box<dyn Any + Send>` has no `Debug` impl; a panic payload is
            // almost always the `&str`/`String` message `panic!` itself
            // constructs, so recover that where possible rather than
            // logging an opaque payload description.
            let message = panic_payload
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| panic_payload.downcast_ref::<String>().map(String::as_str))
                .unwrap_or("<non-string panic payload>");
            tracing::error!(
                message,
                "the process supervisor's runtime driver thread panicked"
            );
        }
        *done = true;
    }
}

#[cfg(unix)]
mod unix {
    use std::collections::{HashMap, VecDeque};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use nix::errno::Errno;
    use nix::sys::signal::{Signal, killpg};
    use nix::unistd::Pid;
    use omnifrons_app::{ProcessId, ProcessTerminalState, SupervisorError};

    use crate::output_capture::FrameSettled;
    use crate::output_capture::{self, OutputTable};
    use crate::record_terminal_order;
    use crate::{GroupMember, SweepMark, Tracked};

    const POLL_INTERVAL: Duration = Duration::from_millis(20);
    const KILL_GRACE: Duration = Duration::from_millis(500);

    use crate::Census;

    /// The outcome of a `killpg` call, classified for what the caller can
    /// safely conclude from it.
    #[derive(Debug, PartialEq, Eq)]
    pub(crate) enum SignalOutcome {
        /// The signal was delivered, or the group was already gone
        /// (`ESRCH`) -- not itself a failure, since the child may have
        /// exited in a race with this call; the reap poll confirms the
        /// actual terminal state.
        Proceed,
        /// `killpg` failed with something other than "group already
        /// gone" (e.g. `EPERM`): the caller cannot tell whether the
        /// signal landed, so the outcome is unproven rather than assumed
        /// delivered.
        Uncertain(Errno),
    }

    /// Classify a `killpg` result into what the caller may safely assume.
    fn classify_killpg_result(result: nix::Result<()>) -> SignalOutcome {
        match result {
            Ok(()) | Err(Errno::ESRCH) => SignalOutcome::Proceed,
            Err(other) => SignalOutcome::Uncertain(other),
        }
    }

    pub(crate) fn stop(
        children: &Mutex<HashMap<ProcessId, Tracked>>,
        terminal_order: &Mutex<VecDeque<ProcessId>>,
        (lingering, sweeping, shared): (
            &Mutex<HashMap<ProcessId, Vec<GroupMember>>>,
            &crate::SweepingSet,
            &crate::CensusShare,
        ),
        outputs: &OutputTable,
        id: ProcessId,
        deadline: Duration,
        (census_bound, in_flight_wait, settle_wait): (usize, Duration, Duration),
    ) -> Result<ProcessTerminalState, SupervisorError> {
        let sweep_ctx = SweepCtx {
            children,
            sweeping,
            outputs,
            id,
            settle_wait,
            census_bound,
            shared,
        };
        let (recorded, members, kept) = entry_at_stop(children, lingering, id)?;
        // Already confirmed terminal: report the same recorded state again.
        // The pid/pgid is touched again only for a self-exit whose
        // descendant held the output past the exit grace, and then only
        // while that group is provably the original one -- the OS may
        // otherwise have recycled the id for something else.
        if let Some(state) = recorded {
            if let Some(members) = members {
                signal_lingering_group(id, &members, deadline);
            }
            return Ok(state);
        }

        // `process_group(0)` at spawn time made the child its own group
        // leader, so its pid doubles as the pgid: killpg targets the
        // whole group, not only the direct child.
        let Ok(raw_pid) = i32::try_from(id.0) else {
            return Err(SupervisorError::UnknownProcess);
        };
        let pgid = Pid::from_raw(raw_pid);

        // Taken *now*, while the child is still unreaped and its
        // descendants still point back at it: once it is reaped they have
        // been reparented away and the chain that identifies them as its
        // descendants is gone for good. A descendant that leaves the
        // process group (`setsid`) is invisible to every `killpg` below but
        // is in this census, which is the whole point of taking one. If the
        // child has already exited on its own and only awaits its reap, the
        // walk links none of them to it, so the census its self-exit reaper
        // kept while it lived is folded in (#199), read only after the walk
        // found the exit, so it holds every walk finished by then. A walk
        // still in flight then publishes only when it ends, and may be the
        // only one that sighted a helper that left the group: it is waited
        // for, at most `in_flight_wait` (the reaper's own bound, which
        // never covers a Stop: once this Stop registered, the reaper reaps
        // nothing). Nothing is held meanwhile, `children` least of all: the
        // reaper and the readers need it. The wait is charged to this
        // Stop's deadline (never longer than the bound). A walk unfinished
        // then leaves the census short of what it would have sighted, so
        // the verdict below is orphan-risk/uncertain, never a clean exit.
        let mut walk_unfinished = false;
        let census = Census::take_at_stop(
            pgid,
            || {
                kept.as_deref().and_then(|kept| {
                    let wait = in_flight_wait.min(deadline);
                    let (census, finished) = recorded_after_refresh(id, kept, wait);
                    walk_unfinished = !finished;
                    census
                })
            },
            census_bound,
        );
        // Before anything is signalled, so the stop that sweeps covers what
        // this one sighted (#337).
        let (census, _contribution) = Contribution::share(shared, id, census, &mut walk_unfinished);

        // Best-effort: a group that has already exited yields ESRCH here,
        // which is not itself a failure -- the loop below confirms the
        // actual terminal state via `try_wait`. Any other error (e.g.
        // EPERM) means we cannot tell whether the signal landed, so that
        // outcome must not be treated as if it had.
        #[cfg(test)]
        crate::gate_stop_before_signal(id);
        tracing::debug!(pid = id.0, "sending SIGTERM to process group");
        if let SignalOutcome::Uncertain(errno) =
            classify_killpg_result(killpg(pgid, Signal::SIGTERM))
        {
            tracing::warn!(
                pid = id.0,
                %errno,
                "killpg(SIGTERM) failed unexpectedly; orphan-risk/uncertain"
            );
            return Ok(ProcessTerminalState::OrphanRiskUncertain);
        }

        if let Some((state, sweep)) = poll_until_reaped(
            children,
            terminal_order,
            sweeping,
            id,
            deadline,
            ProcessTerminalState::Exited { code: None },
        ) {
            // The direct child is reaped; that alone says nothing about
            // what it spawned. `settle` sweeps every recorded descendant
            // that is still running and downgrades this state to
            // `OrphanRiskUncertain` unless all of them -- and the process
            // group itself -- are proven gone.
            let state =
                settle_after_reap(&sweep_ctx, &census, pgid, (state, sweep), walk_unfinished);
            tracing::debug!(pid = id.0, ?state, "process group terminated gracefully");
            return Ok(state);
        }

        tracing::warn!(
            pid = id.0,
            ?deadline,
            "deadline elapsed; escalating to SIGKILL"
        );
        if let SignalOutcome::Uncertain(errno) = send_sigkill(kept.as_deref(), pgid, id) {
            tracing::warn!(
                pid = id.0,
                %errno,
                "killpg(SIGKILL) failed unexpectedly; orphan-risk/uncertain"
            );
            return Ok(ProcessTerminalState::OrphanRiskUncertain);
        }

        if let Some((state, sweep)) = poll_until_reaped(
            children,
            terminal_order,
            sweeping,
            id,
            KILL_GRACE,
            ProcessTerminalState::Killed,
        ) {
            // Same proof obligation as the graceful path above: a reaped
            // direct child is not a contained process tree.
            return Ok(settle_after_reap(
                &sweep_ctx,
                &census,
                pgid,
                (state, sweep),
                walk_unfinished,
            ));
        }

        // Even SIGKILL could not be confirmed reaped within the grace
        // period: descendants are not provably stopped
        // (docs/target-architecture.md § Required failure states).
        tracing::error!(
            pid = id.0,
            "SIGKILL sent but reap unconfirmed; orphan-risk/uncertain"
        );
        Ok(ProcessTerminalState::OrphanRiskUncertain)
    }

    /// Send `SIGKILL` to the group after the deadline. Marked first
    /// ([`Recorded::set_kill_sent`]), so whoever reaps the child after the
    /// signal -- this stop, a concurrent one, the self-exit reaper or an
    /// `observe` -- records `Killed`, not the bare signal exit it would
    /// otherwise see (#347). Taken back when the signal is not known
    /// delivered. The flag lives in the child's entry, so it ends with the
    /// run.
    pub(crate) fn send_sigkill(
        kept: Option<&crate::Recorded>,
        pgid: Pid,
        id: ProcessId,
    ) -> SignalOutcome {
        if let Some(kept) = kept {
            kept.set_kill_sent();
        }
        #[cfg(test)]
        let result = if crate::take_failing_kill(id) {
            Err(Errno::EPERM)
        } else {
            killpg(pgid, Signal::SIGKILL)
        };
        #[cfg(not(test))]
        let result = killpg(pgid, Signal::SIGKILL);
        let outcome = classify_killpg_result(result);
        #[cfg(test)]
        crate::gate_stop_after_sigkill(id);
        #[cfg(not(test))]
        let _ = id;
        if matches!(outcome, SignalOutcome::Uncertain(_))
            && let Some(kept) = kept
        {
            kept.clear_kill_sent();
        }
        outcome
    }

    /// What `stop` finds under `id` on entry: the recorded state and the
    /// lingering members of a `Terminal` entry, or the census a `Running`
    /// one kept.
    #[allow(
        clippy::type_complexity,
        reason = "one private tuple, destructured once"
    )]
    fn entry_at_stop(
        children: &Mutex<HashMap<ProcessId, Tracked>>,
        lingering: &Mutex<HashMap<ProcessId, Vec<GroupMember>>>,
        id: ProcessId,
    ) -> Result<
        (
            Option<ProcessTerminalState>,
            Option<Vec<GroupMember>>,
            Option<Arc<crate::Recorded>>,
        ),
        SupervisorError,
    > {
        let guard = crate::lock_recovery::lock(children, "children");
        match guard.get(&id) {
            None => Err(SupervisorError::UnknownProcess),
            Some(Tracked::Terminal(state)) => Ok((
                Some(*state),
                crate::lock_recovery::lock(lingering, "lingering")
                    .get(&id)
                    .cloned(),
                None,
            )),
            Some(Tracked::Running(_, _, kept, ..)) => Ok((None, None, Some(Arc::clone(kept)))),
        }
    }

    /// What [`settle_after_reap`] needs to find and record a settled state.
    struct SweepCtx<'a> {
        children: &'a Mutex<HashMap<ProcessId, Tracked>>,
        sweeping: &'a crate::SweepingSet,
        outputs: &'a OutputTable,
        id: ProcessId,
        settle_wait: Duration,
        census_bound: usize,
        shared: &'a crate::CensusShare,
    }

    /// A stop's entry in [`crate::CensusShare`], removed when the stop ends
    /// on every path, so the store never outlives the stops that fed it.
    struct Contribution<'a> {
        shared: &'a crate::CensusShare,
        id: ProcessId,
        token: u64,
    }

    impl<'a> Contribution<'a> {
        /// Record `census` for this stop and hand it back with the guard.
        /// Test seams (`CENSUS_SEAMS`) can blind a named thread's census or
        /// keep it out of the store.
        fn share(
            shared: &'a crate::CensusShare,
            id: ProcessId,
            census: Census,
            walk_unfinished: &mut bool,
        ) -> (Census, Self) {
            static NEXT_TOKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
            let token = NEXT_TOKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let guard = Self { shared, id, token };
            #[cfg(test)]
            let (census, unshared, unfinished) = crate::apply_census_seam(census);
            #[cfg(test)]
            {
                *walk_unfinished |= unfinished;
            }
            #[cfg(not(test))]
            let unshared = false;
            if !unshared {
                crate::lock_recovery::lock(shared, "censuses")
                    .entry(id)
                    .or_default()
                    .push((token, census.clone(), *walk_unfinished));
            }
            (census, guard)
        }
    }

    impl Drop for Contribution<'_> {
        fn drop(&mut self) {
            // Poison-tolerant: this runs during unwinding as readily as not.
            let mut guard = crate::lock_recovery::lock(self.shared, "censuses");
            if let Some(entries) = guard.get_mut(&self.id) {
                entries.retain(|(token, ..)| *token != self.token);
                if entries.is_empty() {
                    guard.remove(&self.id);
                }
            }
        }
    }

    impl SweepCtx<'_> {
        /// Every identity any in-flight stop of this id recorded, read now,
        /// when more than one stop contributed (`None` for a lone stop,
        /// whose census stands as it is), and whether the evidence is
        /// incomplete: a contributor's census was unavailable or its walk
        /// unfinished, or the identities exceeded the bound. The identities
        /// stay sweepable whatever the flag says; it only forces the
        /// verdict to `OrphanRiskUncertain`. Takes only the `censuses` lock.
        fn union_with(&self, own: &Census) -> Option<(Census, bool)> {
            let (others, unfinished): (Vec<Census>, bool) = {
                let guard = crate::lock_recovery::lock(self.shared, "censuses");
                let entries = guard.get(&self.id)?;
                if entries.len() < 2 {
                    return None;
                }
                (
                    entries
                        .iter()
                        .map(|(_, census, _)| census.clone())
                        .collect(),
                    entries.iter().any(|(_, _, unfinished)| *unfinished),
                )
            };
            let (all, incomplete) = Census::union_of(own, &others, self.census_bound);
            Some((all, incomplete || unfinished))
        }
    }

    /// The state `stop` returns once `poll_until_reaped` reported the child
    /// reaped (#331). Whichever stop reaped it holds the [`SweepMark`] and
    /// owns the sweep: it sweeps, records the settled state and alone moves
    /// the mark on. A stop that reaped nothing (the entry was already
    /// `Terminal`) asks [`settled_by_sweeper`]: it returns the state another
    /// stop settled, or `OrphanRiskUncertain` when that stop's sweep
    /// outlasts `settle_wait` (recording and sending nothing, the owner
    /// will), and otherwise sweeps and records for itself, as it would
    /// without a sweeper, owning no mark.
    fn settle_after_reap(
        ctx: &SweepCtx<'_>,
        census: &Census,
        pgid: Pid,
        (reaped, sweep): (ProcessTerminalState, Option<SweepMark<'_>>),
        walk_unfinished: bool,
    ) -> ProcessTerminalState {
        if sweep.is_none()
            && let Some(state) = settled_by_sweeper(ctx)
        {
            // The owner swept what it had read when it settled; what this
            // stop sighted and the owner may not have is swept here (#337).
            // That is up to two `SWEEP_GRACE` periods on top of the wait
            // for the owner (`settle_wait`). Sightings not proven gone make
            // the worse verdict win: this stop answers, and the entry
            // keeps from then on, `OrphanRiskUncertain` (no frame is sent;
            // the owner's may already be out with its own verdict).
            #[cfg(all(test, target_os = "linux"))]
            let seam = crate::census_seam();
            #[cfg(not(all(test, target_os = "linux")))]
            let seam: Option<()> = None;
            #[cfg(all(test, target_os = "linux"))]
            let swept = match seam {
                Some(crate::CensusSeam::Uncovered) => true,
                Some(crate::CensusSeam::Unproven) => false,
                _ => census.sweep_survivors(),
            };
            #[cfg(not(all(test, target_os = "linux")))]
            let swept = {
                let _ = seam;
                census.sweep_survivors()
            };
            // A census whose walk was left unfinished may hold unseen
            // escaped descendants: never proven, whatever was swept.
            if swept && !walk_unfinished {
                return state;
            }
            if state != ProcessTerminalState::OrphanRiskUncertain {
                downgrade_settled_state(ctx);
            }
            return ProcessTerminalState::OrphanRiskUncertain;
        }
        // The union of every concurrent stop's sightings, read now (#337).
        let union = ctx.union_with(census);
        let (all, incomplete) = union
            .as_ref()
            .map_or((census, false), |(all, incomplete)| (all, *incomplete));
        let state = settled(all, pgid, reaped, walk_unfinished || incomplete);
        record_settled_state(
            ctx.children,
            ctx.sweeping,
            ctx.outputs,
            ctx.id,
            state,
            sweep.as_ref(),
        );
        state
    }

    /// Replace the settled state in the entry by `OrphanRiskUncertain`, for
    /// a stop that adopted another stop's verdict and could not prove its
    /// own sightings gone. Under `children` alone, as `record_settled_state`
    /// writes the entry; no mark moves and no frame is sent.
    fn downgrade_settled_state(ctx: &SweepCtx<'_>) {
        let mut guard = crate::lock_recovery::lock(ctx.children, "children");
        if let Some(tracked @ Tracked::Terminal(_)) = guard.get_mut(&ctx.id) {
            *tracked = Tracked::Terminal(ProcessTerminalState::OrphanRiskUncertain);
        }
    }

    /// What a stop that reaped nothing does about a sweep by another stop
    /// (#331): `Some(state)` is the state it returns, sweeping and recording
    /// nothing; `None` makes it sweep and record for itself, owning no mark.
    /// Each round, taking `children` and then `sweeping` (the existing
    /// nesting) and then, after both are released, `outputs`:
    /// - the reaping stop is `Sweeping`: wait, bounded by `settle_wait`; at
    ///   the bound answer `OrphanRiskUncertain` (not proven yet) and leave
    ///   the recording and the `State` frame to the owner;
    /// - it is `Recorded`: its settled state is in the entry;
    /// - no mark: a confirmed state recorded for the id is the settled one
    ///   (the owner finished, or `observe` confirmed the `OrphanRiskUncertain`
    ///   an owner that unwound left in the entry, see [`SweepMark`]); none
    ///   means the owner abandoned its sweep and nothing confirmed that
    ///   state yet, or there never was one, and this stop sweeps. An id whose
    ///   output entry is gone had its frame sent already, so the entry's
    ///   state is the settled one (`FrameSettled::Gone`).
    ///
    /// No lock is held across the sleep.
    fn settled_by_sweeper(ctx: &SweepCtx<'_>) -> Option<ProcessTerminalState> {
        let waited = Instant::now();
        loop {
            #[cfg(test)]
            crate::park_adopter_round(ctx.id);
            let phase = {
                let guard = crate::lock_recovery::lock(ctx.children, "children");
                let phase = crate::lock_recovery::lock(ctx.sweeping, "sweeping")
                    .get(&ctx.id)
                    .copied();
                if phase == Some(crate::SweepPhase::Recorded)
                    && let Some(Tracked::Terminal(state)) = guard.get(&ctx.id)
                {
                    return Some(*state);
                }
                phase
            };
            if phase.is_none() {
                return match crate::output_capture::frame_settled(ctx.outputs, ctx.id) {
                    FrameSettled::Confirmed(state) => Some(state),
                    FrameSettled::Unconfirmed => None,
                    FrameSettled::Gone => {
                        match crate::lock_recovery::lock(ctx.children, "children").get(&ctx.id) {
                            Some(Tracked::Terminal(state)) => Some(*state),
                            _ => None,
                        }
                    }
                };
            }
            if waited.elapsed() >= ctx.settle_wait {
                tracing::warn!(
                    pid = ctx.id.0,
                    "another stop's settled state not recorded in time; reporting orphan-risk"
                );
                return Some(ProcessTerminalState::OrphanRiskUncertain);
            }
            std::thread::sleep(crate::SETTLE_POLL);
        }
    }

    /// The census the child's reaper shared, once its refresh in flight has
    /// ended, or `in_flight_wait` after the call at the latest: `true` when
    /// none is left in flight ([`Recorded::census_after_refresh`]).
    fn recorded_after_refresh(
        id: ProcessId,
        kept: &crate::Recorded,
        in_flight_wait: Duration,
    ) -> (Option<Census>, bool) {
        #[cfg(all(test, target_os = "linux"))]
        crate::STOP_WAITS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(id.0);
        let (census, finished) = kept.census_after_refresh(in_flight_wait);
        if !finished {
            tracing::warn!(
                pid = id.0,
                "a census refresh was still running {in_flight_wait:?} after the child's \
                 exit; stopping without it, so the verdict is orphan-risk/uncertain"
            );
        }
        (census, finished)
    }

    /// [`Census::settle`], except that a census known to be short
    /// (`walk_unfinished`: a refresh in flight at the exit never ended in
    /// time) never proves a clean stop. The sweep still runs: what the
    /// census holds is signalled either way.
    fn settled(
        census: &Census,
        pgid: Pid,
        reaped: ProcessTerminalState,
        walk_unfinished: bool,
    ) -> ProcessTerminalState {
        // The child is reaped and its entry carries only the reap-derived
        // state: the window a test holds open with `HELD_REAPS`.
        #[cfg(test)]
        crate::hold_reaper_before_reap(ProcessId(u32::try_from(pgid.as_raw()).unwrap_or(0)));
        #[cfg(test)]
        {
            let swept = u32::try_from(pgid.as_raw()).unwrap_or(0);
            crate::SWEEP_CALLS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(swept);
            let mut panicking = crate::PANICKING_SWEEPS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(at) = panicking.iter().position(|armed| *armed == swept) {
                panicking.remove(at);
                drop(panicking);
                panic!("sweep panicked on purpose (test)");
            }
        }
        let state = census.settle(pgid, reaped);
        if walk_unfinished {
            ProcessTerminalState::OrphanRiskUncertain
        } else {
            state
        }
    }

    /// Record `state` as this child's settled terminal state: the one
    /// [`stop`] is about to return, after the descendant census has had its
    /// say, not the reap-derived one that preceded it.
    ///
    /// The entry is already `Tracked::Terminal` by the time this runs
    /// ([`poll_until_reaped`] put it there, with the reap-derived state, so
    /// the `Child` handle is dropped the moment the reap is confirmed).
    /// Overwriting it here is what keeps a later `observe`, a later `stop`,
    /// and the final `State` frame telling the same story as the `stop`
    /// call that proved it -- rather than the strictly weaker claim the
    /// reap alone supported. During the sweep itself (bounded, and only
    /// when something was actually found to sweep) the entry still carries
    /// the earlier reap-derived state, but `stop` is registered in
    /// `Inner::stopping` meanwhile: a concurrent `observe` reports the
    /// child as still running, a second `stop` waits for this state, and
    /// the final `State` frame is sent only below (#314).
    pub(crate) fn record_settled_state(
        children: &Mutex<HashMap<ProcessId, Tracked>>,
        sweeping: &crate::SweepingSet,
        outputs: &OutputTable,
        id: ProcessId,
        state: ProcessTerminalState,
        owned_sweep: Option<&SweepMark<'_>>,
    ) {
        {
            let mut guard = crate::lock_recovery::lock(children, "children");
            if let Some(tracked) = guard.get_mut(&id) {
                *tracked = Tracked::Terminal(state);
            }
            // Cleared in the same critical section that records the settled
            // state, and before the frame below: whoever observes the
            // `State` frame then finds `observe` reporting it terminal.
            // Only by the stop that set the mark (#331): one that did not
            // reap the child never clears the reaping stop's.
            if owned_sweep.is_some() {
                crate::lock_recovery::lock(sweeping, "sweeping")
                    .insert(id, crate::SweepPhase::Recorded);
            }
        }
        // Output capture learns the terminal state only here, once it is
        // settled: its final `State` frame is sent at most once, so sending
        // it with the reap-derived state first would publish a claim this
        // stop had not yet proven.
        output_capture::record_confirmed_state(outputs, id, state);
    }

    /// Stop's reach into the process group of a child that already exited
    /// on its own, while a descendant still held its output (S5d): the
    /// recorded state does not change -- the run already ended with it --
    /// but its lingering group is signalled like a running child's,
    /// `SIGTERM` then, after `deadline`, `SIGKILL`.
    ///
    /// Only while the group is provably the original one: a member
    /// recorded with the verdict is still in it with its recorded start
    /// time, so the group id (the reaped child's pid) cannot have been
    /// recycled ([`crate::group_still_original`]). Those members are only
    /// descendants the census sighted while the child lived, and members
    /// read in its group while the exited child was still an unreaped
    /// zombie: the zombie holds the pid that is also the group's id, so
    /// that id cannot have been reused yet ([`crate::reap_after_exit_census`]
    /// reaps only after that read). A process first seen in the group after
    /// the reap may belong to an unrelated group that took over the id, and
    /// never authorizes a signal. Once no recorded member is left, nothing
    /// more is signalled, even if a process that joined the group later is
    /// still in it; Stop then reports the recorded state alone.
    fn signal_lingering_group(id: ProcessId, members: &[GroupMember], deadline: Duration) {
        let Ok(raw_pid) = i32::try_from(id.0) else {
            return;
        };
        let pgid = Pid::from_raw(raw_pid);
        for (signal, budget) in [(Signal::SIGTERM, deadline), (Signal::SIGKILL, KILL_GRACE)] {
            if !crate::group_still_original(pgid, members) {
                return;
            }
            tracing::debug!(pid = id.0, ?signal, "signalling a lingering process group");
            if let SignalOutcome::Uncertain(errno) = classify_killpg_result(killpg(pgid, signal)) {
                tracing::warn!(
                    pid = id.0,
                    %errno,
                    "killpg on a lingering process group failed unexpectedly"
                );
                return;
            }
            let start = Instant::now();
            while crate::group_still_original(pgid, members) && start.elapsed() < budget {
                std::thread::sleep(POLL_INTERVAL);
            }
        }
        if crate::group_still_original(pgid, members) {
            tracing::warn!(
                pid = id.0,
                "a recorded member of a lingering process group outlived SIGKILL"
            );
        }
    }

    /// Poll `try_wait` until the child is reaped or `budget` elapses.
    ///
    /// On reap, evicts the entry to `Tracked::Terminal` (dropping the
    /// `Child` handle) and returns the exit-derived terminal state
    /// (`Exited` carries the real exit code; the caller-supplied `on_reap`
    /// template is used only to pick `Exited`/`Killed` framing when no
    /// exit code is meaningful, e.g. after a signal). Until reap is
    /// confirmed, the entry is left `Running`: its pid cannot yet have
    /// been recycled by the OS.
    ///
    /// The state recorded here is about the *direct child* only. What the
    /// caller may finally report also depends on its descendants, so
    /// publishing it to output capture is deliberately left to
    /// [`record_settled_state`], after that proof exists.
    fn poll_until_reaped<'a>(
        children: &'a Mutex<HashMap<ProcessId, Tracked>>,
        terminal_order: &Mutex<VecDeque<ProcessId>>,
        sweeping: &'a crate::SweepingSet,
        id: ProcessId,
        budget: Duration,
        on_reap: ProcessTerminalState,
    ) -> Option<(ProcessTerminalState, Option<SweepMark<'a>>)> {
        let start = Instant::now();
        loop {
            {
                let mut guard = crate::lock_recovery::lock(children, "children");
                let tracked = guard.get_mut(&id).expect("checked present by the caller");
                let Tracked::Running(child, _, kept, ..) = tracked else {
                    // Reaped and recorded by the self-exit reaper (or an
                    // `observe`) after this call's own `Running` check:
                    // report that same recorded state.
                    let Tracked::Terminal(state) = tracked else {
                        unreachable!("the entry is not Running, so it is Terminal")
                    };
                    return Some((*state, None));
                };
                if let Ok(Some(status)) = child.try_wait() {
                    // A stop that killed after its deadline marked it before
                    // the signal (#347): this poll may be a concurrent
                    // stop's graceful one, and still reaps a killed child.
                    let state = match on_reap {
                        ProcessTerminalState::Exited { .. }
                            if kept.kill_sent() && crate::ended_by_sigkill(status) =>
                        {
                            ProcessTerminalState::Killed
                        }
                        ProcessTerminalState::Exited { .. } => ProcessTerminalState::Exited {
                            code: status.code(),
                        },
                        other => other,
                    };
                    *tracked = Tracked::Terminal(state);
                    // Marked in this critical section, so no one sees this
                    // `Terminal` without the mark (`children` then
                    // `sweeping`). The caller's guard ends it.
                    crate::lock_recovery::lock(sweeping, "sweeping")
                        .insert(id, crate::SweepPhase::Sweeping);
                    let mark = SweepMark {
                        children,
                        sweeping,
                        id,
                    };
                    drop(guard);
                    record_terminal_order(children, terminal_order, id);
                    return Some((state, Some(mark)));
                }
            }
            let elapsed = start.elapsed();
            if elapsed >= budget {
                return None;
            }
            std::thread::sleep(POLL_INTERVAL.min(budget.saturating_sub(elapsed)));
        }
    }

    /// What a bounded reap attempt concluded.
    #[derive(Debug, PartialEq, Eq)]
    pub(crate) enum BoundedReap {
        /// `try_wait` reported an exit status: the child is reaped, and
        /// whatever handle `try_wait` belongs to knows it.
        Reaped,
        /// Still not reapable when the budget ran out.
        GaveUp,
        /// `try_wait` itself failed. Retrying an error learns nothing, so
        /// the attempt ends there.
        Failed(std::io::ErrorKind),
    }

    /// Poll `try_wait` every `poll` until it reports an exit status, fails,
    /// or `budget` is spent. The deadline is checked after each poll, so
    /// this can outlast `budget` by one `poll` and one `try_wait`, never by
    /// more.
    ///
    /// Takes the poll as a closure so the supervisor's `Drop` can hand it
    /// its own `Child::try_wait` -- reaping *through* that handle rather
    /// than behind its back -- and so the bound itself is testable without
    /// a process that refuses to be reaped.
    pub(crate) fn reap_within(
        budget: Duration,
        poll: Duration,
        mut try_wait: impl FnMut() -> std::io::Result<Option<std::process::ExitStatus>>,
    ) -> BoundedReap {
        let deadline = Instant::now() + budget;
        loop {
            match try_wait() {
                Ok(Some(_status)) => return BoundedReap::Reaped,
                Ok(None) if Instant::now() < deadline => std::thread::sleep(poll),
                Ok(None) => return BoundedReap::GaveUp,
                Err(error) => return BoundedReap::Failed(error.kind()),
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::SignalOutcome;
        use super::classify_killpg_result;
        use nix::errno::Errno;
        use omnifrons_app::{ProcessId, ProcessTerminalState};
        use std::collections::HashMap;
        use std::sync::{Arc, Mutex};

        #[test]
        fn ok_proceeds() {
            assert!(matches!(
                classify_killpg_result(Ok(())),
                SignalOutcome::Proceed
            ));
        }

        #[test]
        fn esrch_proceeds_as_group_already_gone() {
            assert!(matches!(
                classify_killpg_result(Err(Errno::ESRCH)),
                SignalOutcome::Proceed
            ));
        }

        #[test]
        fn eperm_is_uncertain() {
            assert!(matches!(
                classify_killpg_result(Err(Errno::EPERM)),
                SignalOutcome::Uncertain(Errno::EPERM)
            ));
        }

        #[test]
        fn other_errno_is_uncertain() {
            assert!(matches!(
                classify_killpg_result(Err(Errno::EINVAL)),
                SignalOutcome::Uncertain(Errno::EINVAL)
            ));
        }

        /// The tables [`super::settled_by_sweeper`] reads, built by hand so
        /// each branch of its decision is reached without a process.
        struct Tables {
            children: std::sync::Mutex<HashMap<ProcessId, crate::Tracked>>,
            sweeping: crate::SweepingSet,
            outputs: crate::output_capture::OutputTable,
            shared: crate::CensusShare,
        }

        /// What the output table holds for the child.
        #[derive(Clone, Copy)]
        enum Frame {
            /// No entry: its `State` frame was sent and its receiver taken.
            Absent,
            /// An entry with no confirmed state yet.
            Unconfirmed,
            /// An entry holding this confirmed state.
            Confirmed(ProcessTerminalState),
        }

        const ID: ProcessId = ProcessId(4242);
        const REAPED: ProcessTerminalState = ProcessTerminalState::Exited { code: None };
        const RECORDED: ProcessTerminalState = ProcessTerminalState::Killed;

        impl Tables {
            /// A reaped child (`Terminal(state)` when `state` is given), a
            /// mark in `phase` if any, and the output table's `frame`.
            fn new(
                state: Option<ProcessTerminalState>,
                phase: Option<crate::SweepPhase>,
                frame: Frame,
            ) -> Self {
                let outputs: crate::output_capture::OutputTable =
                    Arc::new(Mutex::new(HashMap::new()));
                if !matches!(frame, Frame::Absent) {
                    outputs
                        .lock()
                        .expect("outputs poisoned")
                        .insert(ID, crate::output_capture::new_channel(0).0);
                }
                if let Frame::Confirmed(confirmed) = frame {
                    crate::output_capture::record_confirmed_state(&outputs, ID, confirmed);
                }
                Self {
                    children: Mutex::new(
                        state
                            .map(|state| (ID, crate::Tracked::Terminal(state)))
                            .into_iter()
                            .collect(),
                    ),
                    sweeping: Mutex::new(phase.map(|phase| (ID, phase)).into_iter().collect()),
                    outputs,
                    shared: Mutex::new(HashMap::new()),
                }
            }

            fn decide(&self, settle_wait: Duration) -> Option<ProcessTerminalState> {
                super::settled_by_sweeper(&super::SweepCtx {
                    children: &self.children,
                    sweeping: &self.sweeping,
                    outputs: &self.outputs,
                    id: ID,
                    settle_wait,
                    census_bound: 16,
                    shared: &self.shared,
                })
            }
        }

        /// A generous bound for the branches that must not reach it.
        const LONG: Duration = Duration::from_secs(30);

        #[test]
        fn a_recorded_mark_answers_the_entry_state() {
            let tables = Tables::new(
                Some(RECORDED),
                Some(crate::SweepPhase::Recorded),
                Frame::Unconfirmed,
            );
            assert_eq!(tables.decide(LONG), Some(RECORDED));
        }

        #[test]
        fn a_sweeping_mark_past_the_bound_answers_orphan_risk() {
            let tables = Tables::new(
                Some(REAPED),
                Some(crate::SweepPhase::Sweeping),
                Frame::Unconfirmed,
            );
            assert_eq!(
                tables.decide(Duration::from_millis(30)),
                Some(ProcessTerminalState::OrphanRiskUncertain)
            );
        }

        #[test]
        fn a_sweeping_mark_that_ends_in_time_answers_what_the_owner_recorded() {
            let tables = std::sync::Arc::new(Tables::new(
                Some(REAPED),
                Some(crate::SweepPhase::Sweeping),
                Frame::Unconfirmed,
            ));
            let owner = std::sync::Arc::clone(&tables);
            let ends = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(30));
                let mut children = owner.children.lock().expect("children poisoned");
                children.insert(ID, crate::Tracked::Terminal(RECORDED));
                owner
                    .sweeping
                    .lock()
                    .expect("sweeping poisoned")
                    .insert(ID, crate::SweepPhase::Recorded);
            });
            assert_eq!(tables.decide(LONG), Some(RECORDED));
            ends.join().expect("the owner thread must not panic");
        }

        #[test]
        fn no_mark_and_a_confirmed_state_answers_that_state() {
            let tables = Tables::new(Some(REAPED), None, Frame::Confirmed(RECORDED));
            assert_eq!(tables.decide(LONG), Some(RECORDED));
        }

        #[test]
        fn no_mark_and_no_confirmed_state_makes_the_stop_sweep() {
            let tables = Tables::new(Some(REAPED), None, Frame::Unconfirmed);
            assert_eq!(tables.decide(LONG), None);
        }

        #[test]
        fn no_mark_and_no_output_entry_answers_the_terminal_state() {
            let tables = Tables::new(Some(RECORDED), None, Frame::Absent);
            assert_eq!(tables.decide(LONG), Some(RECORDED));
        }

        #[test]
        fn no_mark_no_output_entry_and_no_terminal_entry_makes_the_stop_sweep() {
            let tables = Tables::new(None, None, Frame::Absent);
            assert_eq!(tables.decide(LONG), None);
        }

        use std::io;
        use std::os::unix::process::ExitStatusExt as _;
        use std::process::ExitStatus;
        use std::time::{Duration, Instant};

        use super::{BoundedReap, reap_within};

        const POLL: Duration = Duration::from_millis(1);

        /// A child that is reaped on a later poll is reported reaped, and
        /// polling stops there.
        #[test]
        fn a_child_reaped_on_a_later_poll_is_reaped() {
            let mut polls = 0;
            let outcome = reap_within(Duration::from_secs(5), POLL, || {
                polls += 1;
                Ok((polls == 3).then(|| ExitStatus::from_raw(0)))
            });
            assert_eq!(outcome, BoundedReap::Reaped);
            assert_eq!(polls, 3, "polling must stop at the reap");
        }

        /// A child that never becomes reapable is given up on once the
        /// budget is spent -- bounded, never a hang.
        #[test]
        fn a_child_never_reapable_is_given_up_on_within_the_budget() {
            let budget = Duration::from_millis(40);
            let started = Instant::now();
            let outcome = reap_within(budget, POLL, || Ok(None));
            assert_eq!(outcome, BoundedReap::GaveUp);
            assert!(started.elapsed() >= budget, "it must use its budget");
            assert!(
                started.elapsed() < Duration::from_secs(2),
                "and must not outlive it by much"
            );
        }

        /// A failing `try_wait` ends the attempt at once: retrying an error
        /// learns nothing.
        #[test]
        fn a_failing_try_wait_ends_the_attempt_at_once() {
            // Derived, not named: the kind an errno maps to is the standard
            // library's business and differs across versions.
            let failure = || io::Error::from_raw_os_error(nix::libc::ECHILD);
            let mut polls = 0;
            let outcome = reap_within(Duration::from_secs(5), POLL, || {
                polls += 1;
                Err(failure())
            });
            assert_eq!(outcome, BoundedReap::Failed(failure().kind()));
            assert_eq!(polls, 1);
        }
    }
}

/// Windows containment: a Job Object per child ([`job`]), created and
/// assigned at spawn ([`contain`]), terminated whole by `stop` and by the
/// supervisor's drop, with `KILL_ON_JOB_CLOSE` as the backstop when the entry
/// is evicted or this process dies.
///
/// A job holds the child's descendants wherever they go: unlike a unix
/// process group, a descendant cannot leave it (no breakaway is allowed), so
/// "the child is reaped and the job is empty" is a proof of containment
/// where the unix side needs a `/proc` census. `stop` reports
/// [`ProcessTerminalState::Killed`] on exactly that proof, evicts the entry
/// to `Terminal`, and so frees the running cap and lets output capture send
/// its final `State` frame. Otherwise (the deadline passed with the child
/// unreaped or the job not empty) it reports `OrphanRiskUncertain` and
/// leaves the entry `Running`, as the unix side does for an unconfirmed
/// stop: the `Child` is still live, so its pid cannot have been recycled.
///
/// A child that had already exited by itself when `stop` runs is settled by
/// the self-exit rule (`reaped_state`), not reported `Killed`: its exit code
/// if its job is empty, `OrphanRiskUncertain` if members remain (terminated).
/// A self-exit's job is re-checked for a short grace before members are
/// believed (`contained_leftovers`).
///
/// What this cannot cover: the instants between a child's creation and its
/// assignment to the job ([`contain`]), and a Windows host that refuses
/// nested jobs (assignment then fails and a still-running child's spawn is
/// refused). A child that exited before its assignment is not refused: it is
/// tracked with an unproven job and settles `OrphanRiskUncertain`.
#[cfg(windows)]
mod windows {
    use std::collections::{HashMap, VecDeque};
    use std::io;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use omnifrons_app::{ProcessId, ProcessTerminalState, SupervisorError};
    use tokio::process::Child;

    use crate::job::Job;
    use crate::output_capture::{self, OutputTable};
    use crate::{Tracked, reaped_state, record_terminal_order};

    /// How often `stop` re-checks the child and its job.
    const POLL_INTERVAL: Duration = Duration::from_millis(20);
    /// How long a refused spawn waits for its killed child to be reapable.
    const REFUSED_REAP_BUDGET: Duration = Duration::from_millis(500);
    /// The exit code the job's processes are terminated with.
    const TERMINATED_EXIT_CODE: u32 = 1;

    /// How a child came to be in, or out of, its job.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum Containment {
        /// Assigned: the job holds the child and every later descendant.
        Assigned,
        /// The child had already exited when the assignment was attempted,
        /// so it could not be assigned (Windows refuses a terminated
        /// process). The job is marked unproven: the child ran, and may have
        /// started a descendant before it exited.
        ExitedFirst,
    }

    /// Assign `child` to `job`. Called under the spawn lock, right after the
    /// spawn.
    ///
    /// The child starts running at `spawn`, so for the instants between its
    /// creation and this call it is outside the job: a child that spawns a
    /// descendant in that window leaves it uncontained. That is the price of
    /// assigning from this side (a suspended start needs a different spawn
    /// API than Tokio's); in practice an agent has not got far enough through
    /// its start-up to launch anything by then.
    ///
    /// If the assignment fails the outcome depends on the child. One that is
    /// still running is refused ([`refuse_uncontained`]): nothing may run
    /// uncontained. One that has already exited is not refused: it ran, its
    /// side effects happened, and refusing would leave it untracked. It is
    /// tracked with its (empty) job marked unproven, so the run settles
    /// `OrphanRiskUncertain`, never a clean exit: containment of whatever it
    /// may have started before exiting was never established.
    pub(crate) fn contain(child: &mut Child, job: &Job) -> io::Result<Containment> {
        let assigned = child
            .raw_handle()
            .ok_or_else(|| {
                io::Error::other("the child already exited, so there is no process handle")
            })
            .and_then(|handle| job.assign(handle));
        let Err(cause) = assigned else {
            return Ok(Containment::Assigned);
        };
        if matches!(child.try_wait(), Ok(Some(_))) {
            tracing::warn!(
                error = %cause,
                "the child exited before it was assigned to its job; \
                 tracking it as orphan-risk/uncertain"
            );
            job.mark_unproven();
            return Ok(Containment::ExitedFirst);
        }
        Err(cause)
    }

    /// Refuse a spawn whose child could not be assigned to its job: kill the
    /// child and give its reap a brief, bounded chance, so nothing is left
    /// running (the `Child`'s `kill_on_drop` is the backstop), and return the
    /// error the launch fails with.
    pub(crate) fn refuse_uncontained(
        child: &mut Child,
        program_label: &str,
        cause: &io::Error,
    ) -> SupervisorError {
        tracing::warn!(
            program = %crate::program_log_name(program_label),
            error = %cause,
            "refusing a process that could not be contained in a job object"
        );
        if let Err(error) = child.start_kill() {
            tracing::warn!(%error, "killing a process that could not be contained failed");
        } else {
            let began = Instant::now();
            while began.elapsed() < REFUSED_REAP_BUDGET {
                match child.try_wait() {
                    Ok(Some(_)) | Err(_) => break,
                    Ok(None) => std::thread::sleep(Duration::from_millis(5)),
                }
            }
        }
        SupervisorError::Spawn(format!(
            "could not contain the process in a job object: {cause}"
        ))
    }

    /// Terminate the job of every entry still `Running`: the supervisor is
    /// being dropped. Best effort, as `Drop` is: the entries' own drop closes
    /// each job next.
    pub(crate) fn terminate_all(children: &Mutex<HashMap<ProcessId, Tracked>>) {
        let guard = crate::lock_recovery::lock(children, "children");
        for (id, tracked) in guard.iter() {
            if let Tracked::Running(.., job) = tracked
                && let Err(error) = job.terminate(TERMINATED_EXIT_CODE)
            {
                tracing::warn!(
                    pid = id.0,
                    %error,
                    "best-effort job termination on supervisor drop failed"
                );
            }
        }
    }

    /// Terminate the job of `id`, then wait up to `deadline` for the child to
    /// be reaped and the job to be empty.
    ///
    /// Returns `Killed` when both are confirmed, evicting the entry to
    /// `Terminal` and recording it as the unix side records a reap
    /// (`record_terminal_order`, then the final `State` frame).
    /// `OrphanRiskUncertain` when the termination failed or the deadline
    /// passed first; the entry then stays `Running`.
    pub(crate) fn stop(
        children: &Mutex<HashMap<ProcessId, Tracked>>,
        terminal_order: &Mutex<VecDeque<ProcessId>>,
        outputs: &OutputTable,
        id: ProcessId,
        deadline: Duration,
    ) -> Result<ProcessTerminalState, SupervisorError> {
        {
            let mut guard = crate::lock_recovery::lock(children, "children");
            let tracked = guard.get_mut(&id).ok_or(SupervisorError::UnknownProcess)?;
            let (child, job) = match tracked {
                // Already confirmed terminal: the same recorded state again.
                Tracked::Terminal(state) => return Ok(*state),
                Tracked::Running(child, .., job) => (child, job),
            };
            // A child that exited by itself before this stop is settled by
            // the rule the self-exit path uses (`reaped_state`): its exit
            // code if its job is empty, `OrphanRiskUncertain` if members
            // remain (they are terminated). Only a child this stop actually
            // terminates is `Killed`.
            if let Ok(Some(status)) = child.try_wait() {
                let state = reaped_state(id, status, job);
                *tracked = Tracked::Terminal(state);
                drop(guard);
                record_terminal_order(children, terminal_order, id);
                output_capture::record_confirmed_state(outputs, id, state);
                return Ok(state);
            }
            tracing::debug!(pid = id.0, "terminating the child's job object");
            // A failure is not final: the job may be empty already (the
            // child exited meanwhile), which the poll below confirms or not.
            if let Err(error) = job.terminate(TERMINATED_EXIT_CODE) {
                tracing::warn!(pid = id.0, %error, "TerminateJobObject failed");
            }
        }

        let start = Instant::now();
        loop {
            {
                let mut guard = crate::lock_recovery::lock(children, "children");
                // Evicted or settled meanwhile (`observe`, or the reaper once
                // this stop's guard is gone): report what is recorded, or
                // that the id is unknown, as unix does; never panic.
                let Some(tracked) = guard.get_mut(&id) else {
                    return Err(SupervisorError::UnknownProcess);
                };
                let (child, job) = match tracked {
                    Tracked::Terminal(state) => return Ok(*state),
                    Tracked::Running(child, .., job) => (child, job),
                };
                // `try_wait` keeps answering with the status once it reaped.
                if matches!(child.try_wait(), Ok(Some(_)))
                    && matches!(job.active_processes(), Ok(0))
                {
                    let state = ProcessTerminalState::Killed;
                    *tracked = Tracked::Terminal(state);
                    drop(guard);
                    record_terminal_order(children, terminal_order, id);
                    output_capture::record_confirmed_state(outputs, id, state);
                    return Ok(state);
                }
            }
            let elapsed = start.elapsed();
            if elapsed >= deadline {
                tracing::warn!(
                    pid = id.0,
                    ?deadline,
                    "the child or its job was not gone by the deadline; orphan-risk/uncertain"
                );
                return Ok(ProcessTerminalState::OrphanRiskUncertain);
            }
            std::thread::sleep(POLL_INTERVAL.min(deadline.saturating_sub(elapsed)));
        }
    }
}

#[cfg(all(test, unix))]
mod self_exit_tests {
    use std::time::Duration;

    use omnifrons_app::{
        FramePayload, ProcessOutput, ProcessSpec, ProcessStatus, ProcessSupervisor,
        ProcessTerminalState,
    };

    use super::{ReapPacing, TokioProcessSupervisor};

    /// A cadence whose slow window ends after 100 ms, so "the child outlives
    /// the window" takes a fraction of a second instead of a minute.
    const SHORT: ReapPacing = ReapPacing {
        fast_poll: Duration::from_millis(5),
        fast_window: Duration::from_millis(50),
        slow_poll: Duration::from_millis(10),
        slow_window: Duration::from_millis(100),
        idle_poll: Duration::from_millis(20),
        census_refresh: Duration::from_secs(1),
        census_idle_refresh: Duration::from_secs(10),
        census_bound: super::CENSUS_SIGHTINGS_BOUND,
        exit_grace: Duration::from_secs(2),
        stall_grace: Duration::from_secs(3),
        settle_wait: Duration::from_secs(5),
        in_flight_wait: super::IN_FLIGHT_REFRESH_WAIT,
    };

    /// Every `State` frame the receiver yields until its channel closes.
    fn drain_states(
        frames: &std::sync::mpsc::Receiver<omnifrons_app::OutputFrame>,
    ) -> Vec<ProcessTerminalState> {
        let mut states = Vec::new();
        while let Ok(frame) = frames.recv_timeout(Duration::from_secs(2)) {
            if let FramePayload::State(state) = frame.payload {
                states.push(state);
            }
        }
        states
    }

    #[test]
    fn a_child_that_exits_after_the_slow_window_still_gets_its_state_frame() {
        let mut supervisor = TokioProcessSupervisor::build_with(None, SHORT);
        // Output closes at once; the child then outlives `SHORT.slow_window`
        // (100 ms) by an order of magnitude before exiting by itself.
        let spec = ProcessSpec::new("/bin/sh").with_args(["-c", "exec 1>&- 2>&-; exec sleep 1"]);
        let id = supervisor.spawn(spec).expect("spawning sh must succeed");
        let frames = supervisor.subscribe(id).expect("subscribe must succeed");

        let end = std::time::Instant::now() + Duration::from_secs(10);
        let state = loop {
            let left = end.saturating_duration_since(std::time::Instant::now());
            match frames.recv_timeout(left) {
                Ok(frame) => {
                    if let FramePayload::State(state) = frame.payload {
                        break Some(state);
                    }
                }
                Err(_) => break None,
            }
        };
        assert_eq!(state, Some(ProcessTerminalState::Exited { code: Some(0) }));
    }

    /// #197: the child's start time is recorded at spawn exactly as `/proc`
    /// reports it, so the exit census can tell that the zombie it reads is
    /// this child and not a process given its pid after a foreign reap.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_childs_start_time_is_recorded_at_spawn() {
        let mut supervisor = TokioProcessSupervisor::new();
        let spec = ProcessSpec::new("/bin/sh").with_args(["-c", "sleep 5"]);
        let id = supervisor.spawn(spec).expect("spawning sh must succeed");

        let stat = std::fs::read_to_string(format!("/proc/{}/stat", id.0))
            .expect("the child's stat must be readable");
        let starttime: u64 = stat[stat.rfind(')').expect("stat has a comm") + 1..]
            .split_whitespace()
            .nth(19)
            .and_then(|field| field.parse().ok())
            .expect("stat has a start time");
        let recorded = match supervisor
            .inner
            .children
            .lock()
            .expect("children mutex poisoned")
            .get(&id)
        {
            Some(super::Tracked::Running(_, started, ..)) => *started,
            _ => panic!("the child must be tracked as running"),
        };
        assert_eq!(recorded, Some(starttime));

        let _ = supervisor.stop(id, Duration::from_secs(5));
    }

    /// #197 (R4-001, R3): a census walk still in flight when the child
    /// exits is awaited and adopted before the reap, while the zombie still
    /// holds the child's pid. Here it is the only walk to sight a helper
    /// that left the group with `setsid`: the first census ends before the
    /// helper exists, and the next walk is held open across the child's
    /// exit (`HELD_WALKS`). Dropped at the reap, it would leave a clean exit
    /// that never names the helper.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_census_walk_in_flight_at_the_exit_is_adopted_before_the_reap() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.subsec_nanos());
        let mut cleanup = HeldWalkCleanup(
            std::env::temp_dir().join(format!(
                "omnifrons-held-walk-{}-{nanos}",
                std::process::id()
            )),
            None,
        );
        std::fs::create_dir(&cleanup.0).expect("the scratch directory must be created");
        let (go, end) = (cleanup.0.join("go"), cleanup.0.join("end"));
        let script = "while [ ! -e \"$1\" ]; do sleep 0.01; done; \
                      setsid sleep 30 >/dev/null 2>&1 </dev/null & echo \"$!\"; \
                      while [ ! -e \"$2\" ]; do sleep 0.01; done; exit 0";

        let mut supervisor = TokioProcessSupervisor::build_with(None, HELD_WALK_PACING);
        let spec = ProcessSpec::new("/bin/sh").with_args([
            "-c".to_owned(),
            script.to_owned(),
            "sh".to_owned(),
            go.to_str().expect("UTF-8 path").to_owned(),
            end.to_str().expect("UTF-8 path").to_owned(),
        ]);
        let id = supervisor.spawn(spec).expect("spawning sh must succeed");
        // Its child exits only once this test lets it.
        forget_exit_waits(id.0);
        let frames = supervisor.subscribe(id).expect("subscribe must succeed");

        // The helper starts only once the first census has ended.
        let first = std::time::Instant::now() + Duration::from_secs(10);
        while !super::CENSUS_TAKES
            .lock()
            .expect("census counter poisoned")
            .contains(&id.0)
        {
            assert!(std::time::Instant::now() < first, "no first census");
            std::thread::sleep(Duration::from_millis(5));
        }
        std::thread::sleep(Duration::from_millis(300));
        std::fs::write(&go, b"").expect("the go file must be written");
        let mut seen = Vec::new();
        let helper = loop {
            let frame = frames
                .recv_timeout(Duration::from_secs(10))
                .expect("the child must print the helper's pid");
            if let FramePayload::Text { text, .. } = &frame.payload
                && let Ok(pid) = text.trim().parse::<i32>()
            {
                break pid;
            }
            seen.push(frame);
        };
        cleanup.1 = Some(helper);
        // Registered only now, with the helper running: the next walk for
        // this child (the first refresh, due 1 s after the first census)
        // is the one held, and it cannot read `/proc` before the helper
        // exists.
        let (walked_tx, walked) = std::sync::mpsc::channel();
        let (release, release_rx) = std::sync::mpsc::channel::<()>();
        let _hold = super::register_hook(
            &super::HELD_WALKS,
            super::HeldWalk {
                pid: id.0,
                walked: walked_tx,
                release: release_rx,
                unwind: false,
            },
        );

        // The held walk has read `/proc` while the child lived; the child
        // then exits while that walk is still in flight.
        walked
            .recv_timeout(Duration::from_secs(10))
            .expect("the held refresh must walk");
        std::fs::write(&end, b"").expect("the end file must be written");
        wait_until_not_running(id.0, Duration::from_secs(2));
        // Released only once the reaper has read the exit and waits for the
        // walk: released earlier, the walk could finish first and be
        // adopted at the top of the loop, the path that existed before this
        // fix.
        wait_for_exit_wait(id.0);
        drop(release);

        while let Ok(frame) = frames.recv_timeout(Duration::from_secs(10)) {
            seen.push(frame);
        }
        let texts = frame_texts(&seen);
        assert_eq!(
            seen.last().map(|frame| &frame.payload),
            Some(&FramePayload::State(
                ProcessTerminalState::OrphanRiskUncertain
            )),
            "frames: {texts:?}"
        );
        let note = format!(
            "descendant {helper} (sleep) left the run's process group and is still running"
        );
        assert!(texts.contains(&note), "frames: {texts:?}");
    }

    /// Polls every 5 ms; the first refresh starts 1 s after the first
    /// census, and no other starts while the held one is in flight.
    #[cfg(target_os = "linux")]
    const HELD_WALK_PACING: ReapPacing = ReapPacing {
        fast_poll: Duration::from_millis(5),
        fast_window: Duration::from_secs(60),
        slow_poll: Duration::from_millis(5),
        slow_window: Duration::from_secs(60),
        idle_poll: Duration::from_millis(5),
        census_refresh: Duration::from_secs(1),
        census_idle_refresh: Duration::from_secs(60),
        census_bound: super::CENSUS_SIGHTINGS_BOUND,
        exit_grace: Duration::from_secs(2),
        stall_grace: Duration::from_secs(30),
        settle_wait: Duration::from_secs(30),
        in_flight_wait: super::IN_FLIGHT_REFRESH_WAIT,
    };

    /// A scratch directory and, once known, a helper pid: the directory is
    /// removed and the helper killed when dropped, even on a failed assert.
    #[cfg(target_os = "linux")]
    struct HeldWalkCleanup(std::path::PathBuf, Option<i32>);

    #[cfg(target_os = "linux")]
    impl Drop for HeldWalkCleanup {
        fn drop(&mut self) {
            if let Some(helper) = self.1 {
                let _ = nix::sys::signal::kill(
                    nix::unistd::Pid::from_raw(helper),
                    nix::sys::signal::Signal::SIGKILL,
                );
            }
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Whether `pid` is running: present, and not a zombie.
    #[cfg(target_os = "linux")]
    fn running(pid: u32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
            stat[stat.rfind(')').map_or(0, |at| at + 1)..]
                .split_whitespace()
                .next()
                != Some("Z")
        })
    }

    /// Wait, at most `budget`, until `pid` is a zombie or gone.
    #[cfg(target_os = "linux")]
    fn wait_until_not_running(pid: u32, budget: Duration) {
        let end = std::time::Instant::now() + budget;
        while running(pid) && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The text of every text frame, in order.
    #[cfg(target_os = "linux")]
    fn frame_texts(frames: &[omnifrons_app::OutputFrame]) -> Vec<String> {
        frames
            .iter()
            .filter_map(|frame| match &frame.payload {
                FramePayload::Text { text, .. } => Some(text.clone()),
                FramePayload::State(_) => None,
            })
            .collect()
    }

    /// A census walk that is still running when the child exits delays
    /// the run's end by at most `IN_FLIGHT_REFRESH_WAIT`: past it the reaper
    /// reaps without the walk, so a stuck `/proc` read cannot hold the final
    /// `State` frame back (Codex review of #206); the walk may have been the
    /// only one to sight a descendant, so the run ends orphan-risk/uncertain.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_census_walk_stuck_at_the_exit_delays_the_end_by_at_most_the_wait() {
        let pacing = ReapPacing {
            census_refresh: Duration::from_millis(50),
            ..HELD_WALK_PACING
        };
        let mut supervisor = TokioProcessSupervisor::build_with(None, pacing);
        // Lives long enough for a refresh to start after the hold below is
        // registered (one every 50 ms), however slow the registration.
        let id = supervisor
            .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", "sleep 1; exit 0"]))
            .expect("spawning sh must succeed");
        let frames = supervisor.subscribe(id).expect("subscribe must succeed");
        let (walked_tx, walked) = std::sync::mpsc::channel();
        let (release, release_rx) = std::sync::mpsc::channel::<()>();
        let _hold = super::register_hook(
            &super::HELD_WALKS,
            super::HeldWalk {
                pid: id.0,
                walked: walked_tx,
                release: release_rx,
                unwind: false,
            },
        );
        walked
            .recv_timeout(Duration::from_secs(10))
            .expect("a refresh must walk and be held");
        let held = std::time::Instant::now();

        // The walk stays held for the whole wait below: the child's
        // remaining second, the bounded wait, and room for a slow host.
        let budget =
            Duration::from_secs(1) + super::IN_FLIGHT_REFRESH_WAIT + Duration::from_secs(3);
        let state = loop {
            let left = budget.saturating_sub(held.elapsed());
            match frames.recv_timeout(left) {
                Ok(frame) => {
                    if let FramePayload::State(state) = frame.payload {
                        break Some(state);
                    }
                }
                Err(_) => break None,
            }
        };
        drop(release);
        assert_eq!(
            state,
            Some(ProcessTerminalState::OrphanRiskUncertain),
            "the run must end within {budget:?} while the walk is stuck, and not as a clean exit"
        );
    }

    /// #197: the walks of `/proc` are shared by every running child of a
    /// supervisor. A refresh requested while a walk is in flight waits for
    /// it, does not fold it (it started before the request), and folds the
    /// next walk, which every refresh queued behind the same walk shares:
    /// eight children whose refreshes all queue behind one held walk take
    /// one walk between them once it ends.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_refreshes_queued_behind_a_walk_share_the_next_one() {
        const CHILDREN: usize = 8;
        // Held before any child exists: the spawn censuses walk on their own,
        // and every first refresh (1 s after it) is requested while it is in
        // flight.
        let other = omnifrons_app::ProcessId(u32::MAX - 1971);
        let (walked_tx, walked) = std::sync::mpsc::channel();
        let (release, release_rx) = std::sync::mpsc::channel::<()>();
        let _hold = super::register_hook(
            &super::HELD_WALKS,
            super::HeldWalk {
                pid: other.0,
                walked: walked_tx,
                release: release_rx,
                unwind: false,
            },
        );
        let mut supervisor = TokioProcessSupervisor::build_with(None, HELD_WALK_PACING);
        let walks = std::sync::Arc::clone(&supervisor.inner.census_walks);
        // Held for over `STUCK_WALK` before the refreshes queue behind it.
        walks.set_stuck_bound(Duration::from_secs(60));
        let holder = std::thread::spawn(move || drop(walks.walk(other)));
        walked
            .recv_timeout(Duration::from_secs(10))
            .expect("the other walk must be held");
        let ids: Vec<u32> = (0..CHILDREN)
            .map(|_| {
                supervisor
                    .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", "sleep 10"]))
                    .expect("spawning sh must succeed")
                    .0
            })
            .collect();
        let walks = std::sync::Arc::clone(&supervisor.inner.census_walks);
        let count = |table: &std::sync::Mutex<Vec<u32>>| {
            table
                .lock()
                .expect("counter poisoned")
                .iter()
                .filter(|pid| ids.contains(pid))
                .count()
        };
        // Every child's first refresh waits for the held walk.
        wait_for_queue(&walks, (CHILDREN, true), "every refresh must wait");
        let queued = count(&super::PROC_WALKS);
        drop(release);
        holder.join().expect("the other walk must end");
        // Every refresh got its walk, well before any second refresh (due
        // 1 s after the first).
        wait_for_queue(&walks, (0, false), "every refresh must get a walk");
        let after = count(&super::PROC_WALKS);
        for id in &ids {
            let _ = supervisor.stop(omnifrons_app::ProcessId(*id), Duration::from_secs(5));
        }

        assert_eq!(
            queued, 0,
            "no child may walk while the other walk is in flight"
        );
        assert_eq!(
            after, 1,
            "the {CHILDREN} refreshes queued behind one walk must share the next one"
        );
    }

    /// Wait, at most 10 s, until `walks` has `expected` refreshes waiting
    /// and a walk in flight or not.
    #[cfg(target_os = "linux")]
    fn wait_for_queue(walks: &super::SharedWalks, expected: (usize, bool), what: &str) {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while walks.queue() != expected {
            assert!(
                std::time::Instant::now() < deadline,
                "{what}: waiting and in flight are {:?}, not {expected:?}",
                walks.queue()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// The advisories of #207: a walk whose walker unwinds still ends
    /// (`Walking`'s drop): it clears the walk in flight, records no walk,
    /// and wakes every refresh waiting for it at once, and the woken
    /// refreshes share one walk of their own. No refresh waits for a walk
    /// that will never finish. Three waiters, each timed when it returns,
    /// tell waking all of them from waking one (independent verification
    /// of the advisories). The stuck bound is raised, so a refresh nobody
    /// wakes stays waiting, and a loaded host cannot make the held walk
    /// look stuck before the refreshes queue (native review).
    #[cfg(target_os = "linux")]
    #[test]
    fn a_walk_that_unwinds_wakes_every_refresh_waiting_for_it() {
        // Far longer than waking a refresh and taking one walk.
        const PROMPT: Duration = Duration::from_millis(500);
        let walks = std::sync::Arc::new(super::SharedWalks::default());
        walks.set_stuck_bound(Duration::from_secs(60));
        let other = omnifrons_app::ProcessId(u32::MAX - 1982);
        let waiters: Vec<u32> = (1983..1986).map(|n| u32::MAX - n).collect();
        let (walked_tx, walked) = std::sync::mpsc::channel();
        let (release, release_rx) = std::sync::mpsc::channel::<()>();
        let _hold = super::register_hook(
            &super::HELD_WALKS,
            super::HeldWalk {
                pid: other.0,
                walked: walked_tx,
                release: release_rx,
                unwind: true,
            },
        );
        let holder = {
            let walks = std::sync::Arc::clone(&walks);
            std::thread::spawn(move || drop(walks.walk(other)))
        };
        walked
            .recv_timeout(Duration::from_secs(10))
            .expect("the other walk must be held");
        let (got_tx, got) = std::sync::mpsc::channel();
        for pid in &waiters {
            let (walks, got_tx, pid) = (std::sync::Arc::clone(&walks), got_tx.clone(), *pid);
            std::thread::spawn(move || {
                drop(walks.walk(omnifrons_app::ProcessId(pid)));
                let _ = got_tx.send(std::time::Instant::now());
            });
        }
        wait_for_queue(
            &walks,
            (waiters.len(), true),
            "every refresh must wait for the held walk",
        );
        let released = std::time::Instant::now();
        drop(release);
        assert!(holder.join().is_err(), "the held walk must unwind");

        for _ in &waiters {
            let at = got
                .recv_timeout(Duration::from_secs(10))
                .expect("every waiting refresh must be woken and get a walk");
            let late = at.saturating_duration_since(released);
            assert!(
                late < PROMPT,
                "a waiting refresh got its walk {late:?} after the unwind"
            );
        }
        assert_eq!(walks.queue(), (0, false), "nothing may be left in flight");
        let taken = super::PROC_WALKS
            .lock()
            .expect("walk counter poisoned")
            .iter()
            .filter(|pid| waiters.contains(pid))
            .count();
        assert_eq!(taken, 1, "the woken refreshes must share one walk");
    }

    /// Everything a unit test's `tracing` subscriber wrote.
    #[cfg(target_os = "linux")]
    #[derive(Clone, Default)]
    struct CapturedLog(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    #[cfg(target_os = "linux")]
    impl std::io::Write for CapturedLog {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0
                .lock()
                .expect("log poisoned")
                .extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[cfg(target_os = "linux")]
    impl CapturedLog {
        /// A dispatcher that writes every event here, `trace` included.
        fn dispatch(&self) -> tracing::Dispatch {
            let log = self.clone();
            tracing::Dispatch::new(
                tracing_subscriber::fmt()
                    .with_max_level(tracing::Level::TRACE)
                    .with_writer(move || log.clone())
                    .finish(),
            )
        }

        fn text(&self) -> String {
            String::from_utf8_lossy(&self.0.lock().expect("log poisoned")).into_owned()
        }
    }

    /// Run `f` on this thread with `dispatch` as its subscriber. A callsite
    /// is cached as uninteresting when first hit on a thread with no
    /// subscriber, as other tests' refreshes do, and with a single
    /// dispatcher registered `tracing` rebuilds that cache from the current
    /// thread's default: rebuilt here, every callsite logs to `dispatch`.
    #[cfg(target_os = "linux")]
    fn logged<T>(dispatch: &tracing::Dispatch, f: impl FnOnce() -> T) -> T {
        tracing::dispatcher::with_default(dispatch, || {
            tracing::callsite::rebuild_interest_cache();
            f()
        })
    }

    /// S6: `spawn` logs a program given by its path under its file name
    /// only, both when the spawn succeeds (`debug`) and when it fails
    /// (`warn`).
    #[cfg(target_os = "linux")]
    #[test]
    fn spawn_logs_only_the_program_file_name() {
        let mut supervisor = TokioProcessSupervisor::new();
        let missing = "/nonexistent-omnifrons-dir/omnifrons-missing-program";
        // Every test's spawn hits the `spawned process` callsite. Its first
        // registration, once per process and possibly by another test's
        // thread with no subscriber, can cache it as unwanted after the
        // rebuild in `logged`: an attempt that captured no such line runs
        // once more, after a new rebuild that registration cannot undo.
        let mut text = String::new();
        for _ in 0..2 {
            let log = CapturedLog::default();
            let writer = log.clone();
            // At `TRACE`, as `CapturedLog::dispatch`: `tracing` keeps one
            // maximum level for every live subscriber, and a lower one here
            // could hide another test's `trace` events.
            let dispatch = tracing::Dispatch::new(
                tracing_subscriber::fmt()
                    .with_ansi(false)
                    .with_max_level(tracing::Level::TRACE)
                    .with_writer(move || writer.clone())
                    .finish(),
            );
            logged(&dispatch, || {
                let spec = ProcessSpec::new("/bin/sh").with_args(["-c", "exit 0"]);
                supervisor.spawn(spec).expect("spawning sh must succeed");
                assert!(
                    supervisor.spawn(ProcessSpec::new(missing)).is_err(),
                    "a missing program fails to spawn"
                );
            });
            text = log.text();
            if text.contains("spawned process") {
                break;
            }
        }

        let lines_with = |message: &str| -> Vec<String> {
            text.lines()
                .filter(|line| line.contains(message))
                .map(str::to_owned)
                .collect()
        };
        let spawned = lines_with("spawned process");
        assert!(
            spawned.len() == 1 && spawned[0].contains("program=sh pid="),
            "the spawn is logged under the file name: {text}"
        );
        let failed = lines_with("failed to spawn process");
        assert!(
            failed.len() == 1 && failed[0].contains("program=omnifrons-missing-program error="),
            "the failed spawn is logged under the file name: {text}"
        );
        assert!(
            !text.contains("/bin/sh") && !text.contains("/nonexistent-omnifrons-dir"),
            "no log line carries the program's directory: {text}"
        );
    }

    /// The advisories of #207: a stuck walk no longer stalls every child's
    /// refresh. A refresh waits for another child's walk only until that
    /// walk is `STUCK_WALK` old, then walks on its own, as when each child
    /// walked for itself, so one stuck walk again stalls only its own
    /// refresh. The stuck walk is warned about once, each refresh reports
    /// how it got its walk (which it traces), and the stuck walk, once it
    /// ends, does not replace the newer walk the refreshes took meanwhile.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_refresh_walks_on_its_own_past_a_stuck_walk() {
        let walks = std::sync::Arc::new(super::SharedWalks::default());
        let other = omnifrons_app::ProcessId(u32::MAX - 1974);
        let waiter = omnifrons_app::ProcessId(u32::MAX - 1975);
        let (walked_tx, walked) = std::sync::mpsc::channel();
        let (release, release_rx) = std::sync::mpsc::channel::<()>();
        let _hold = super::register_hook(
            &super::HELD_WALKS,
            super::HeldWalk {
                pid: other.0,
                walked: walked_tx,
                release: release_rx,
                unwind: false,
            },
        );
        let holder = {
            let walks = std::sync::Arc::clone(&walks);
            std::thread::spawn(move || drop(walks.walk(other)))
        };
        walked
            .recv_timeout(Duration::from_secs(10))
            .expect("the other walk must be held");
        let log = CapturedLog::default();
        let dispatch = log.dispatch();
        let mut last = None;
        for refresh in 1..=2 {
            let (got_tx, got) = std::sync::mpsc::channel();
            let (walks, dispatch) = (std::sync::Arc::clone(&walks), dispatch.clone());
            std::thread::spawn(move || {
                let not_exiting = std::sync::atomic::AtomicBool::new(false);
                let (walk, how) = logged(&dispatch, || {
                    walks.walk_how(waiter, &not_exiting, std::time::Instant::now())
                });
                let walk = walk.expect("a child that is not exiting always gets a walk");
                let _ = got_tx.send((walk.started, how));
            });
            let (started, how) = got
                .recv_timeout(super::STUCK_WALK + Duration::from_secs(5))
                .unwrap_or_else(|_| panic!("refresh {refresh} must not wait for a stuck walk"));
            assert_eq!(how, super::How::PastStuck, "refresh {refresh}");
            last = Some(started);
        }
        let stuck = walks.queue();
        drop(release);
        holder
            .join()
            .expect("the stuck walk must end once released");

        assert_eq!(
            stuck,
            (0, true),
            "the stuck walk must still be in flight, with no refresh waiting for it"
        );
        let own = super::PROC_WALKS
            .lock()
            .expect("walk counter poisoned")
            .iter()
            .filter(|pid| **pid == waiter.0)
            .count();
        assert_eq!(own, 2, "each refresh must take a walk of its own");
        assert_eq!(
            walks.latest_started(),
            last,
            "the stuck walk, older, must not replace the latest walk"
        );
        let text = log.text();
        assert_eq!(
            text.matches("census refreshes walk on their own").count(),
            1,
            "the stuck walk must be warned about once: {text}"
        );
    }

    /// Forget every exit wait recorded for `pid`, which an earlier test's
    /// child may have held: called before this test's child can exit.
    #[cfg(target_os = "linux")]
    fn forget_exit_waits(pid: u32) {
        super::EXIT_WAITS
            .lock()
            .expect("exit wait counter poisoned")
            .retain(|waited| *waited != pid);
    }

    /// Wait, at most 10 s, until the reaper of `pid` has raised `exiting`
    /// at the child's exit and waits for its refresh in flight, and consume
    /// that record.
    #[cfg(target_os = "linux")]
    fn wait_for_exit_wait(pid: u32) {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            {
                let mut waits = super::EXIT_WAITS
                    .lock()
                    .expect("exit wait counter poisoned");
                if let Some(at) = waits.iter().position(|waited| *waited == pid) {
                    waits.remove(at);
                    return;
                }
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the reaper must wait for the refresh in flight at the exit"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Hold the next walk taken for `other` on `walks`, from a thread of
    /// its own, once that walk has read `/proc`. Returns the thread, the
    /// sender that releases the walk (as does dropping it), and the hold.
    #[cfg(target_os = "linux")]
    fn hold_a_walk(
        walks: &std::sync::Arc<super::SharedWalks>,
        other: omnifrons_app::ProcessId,
    ) -> (
        std::thread::JoinHandle<()>,
        std::sync::mpsc::Sender<()>,
        super::HookRegistration<super::HeldWalk>,
    ) {
        let (walked_tx, walked) = std::sync::mpsc::channel();
        let (release, release_rx) = std::sync::mpsc::channel::<()>();
        let hold = super::register_hook(
            &super::HELD_WALKS,
            super::HeldWalk {
                pid: other.0,
                walked: walked_tx,
                release: release_rx,
                unwind: false,
            },
        );
        let holder = {
            let walks = std::sync::Arc::clone(walks);
            std::thread::spawn(move || drop(walks.walk(other)))
        };
        walked
            .recv_timeout(Duration::from_secs(10))
            .expect("the other walk must be held");
        (holder, release, hold)
    }

    /// How many `/proc` walks the refreshes of `pid` took.
    #[cfg(target_os = "linux")]
    fn walks_taken_for(pid: u32) -> usize {
        super::PROC_WALKS
            .lock()
            .expect("walk counter poisoned")
            .iter()
            .filter(|walker| **walker == pid)
            .count()
    }

    /// A refresh for `waiter` on its own thread, whose child exits (its
    /// `exiting` is raised) once the refresh waits for the walk in flight,
    /// which is then released. Returns the walk's start and how it was got.
    #[cfg(target_os = "linux")]
    fn refresh_across_the_exit(
        walks: &std::sync::Arc<super::SharedWalks>,
        waiter: omnifrons_app::ProcessId,
        not_before: std::time::Instant,
        release: std::sync::mpsc::Sender<()>,
        holder: std::thread::JoinHandle<()>,
    ) -> (Option<std::time::Instant>, super::How) {
        let exiting = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (got_tx, got) = std::sync::mpsc::channel();
        {
            let (walks, exiting) = (
                std::sync::Arc::clone(walks),
                std::sync::Arc::clone(&exiting),
            );
            std::thread::spawn(move || {
                let (walk, how) = walks.walk_how(waiter, &exiting, not_before);
                let _ = got_tx.send((walk.map(|walk| walk.started), how));
            });
        }
        wait_for_queue(walks, (1, true), "the refresh must wait for the held walk");
        walks.raise_exiting(&exiting);
        drop(release);
        holder.join().expect("the held walk must end");
        got.recv_timeout(Duration::from_secs(10))
            .expect("the refresh must end once the walk it waited for ends")
    }

    /// The advisories of #207: at the child's exit, a refresh still waiting
    /// for another child's walk folds that walk once it ends, though it
    /// started before the refresh was requested, and takes no walk of its
    /// own after it: a walk started after the exit cannot link a
    /// descendant to the child, so waiting for one only delayed the exit.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_refresh_waiting_at_the_exit_folds_the_walk_in_flight() {
        let walks = std::sync::Arc::new(super::SharedWalks::default());
        let other = omnifrons_app::ProcessId(u32::MAX - 1976);
        let waiter = omnifrons_app::ProcessId(u32::MAX - 1977);
        let not_before = std::time::Instant::now();
        let (holder, release, _hold) = hold_a_walk(&walks, other);

        let (started, how) = refresh_across_the_exit(&walks, waiter, not_before, release, holder);
        assert_eq!(how, super::How::InFlightAtExit);
        assert_eq!(started, walks.latest_started(), "the walk it waited for");
        assert_eq!(walks_taken_for(waiter.0), 0, "no walk of its own");
    }

    /// The advisories of #207: at the child's exit, the walk in flight is
    /// not folded if it started before the census the refresh folds into
    /// was taken: it may not even contain the child, and it would drop
    /// what that census sighted since. The refresh then folds nothing, and
    /// still takes no walk of its own.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_refresh_at_the_exit_never_folds_a_walk_older_than_its_census() {
        let walks = std::sync::Arc::new(super::SharedWalks::default());
        let other = omnifrons_app::ProcessId(u32::MAX - 1978);
        let waiter = omnifrons_app::ProcessId(u32::MAX - 1979);
        let (holder, release, _hold) = hold_a_walk(&walks, other);
        let not_before = std::time::Instant::now();

        let (started, how) = refresh_across_the_exit(&walks, waiter, not_before, release, holder);
        assert_eq!((started, how), (None, super::How::NoneAtExit));
        assert_eq!(walks_taken_for(waiter.0), 0, "no walk of its own");
    }

    /// The advisories of #207: a refresh that starts after the child's exit
    /// was noticed takes no walk at all.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_refresh_that_starts_after_the_exit_takes_no_walk() {
        let walks = super::SharedWalks::default();
        let waiter = omnifrons_app::ProcessId(u32::MAX - 1980);
        let exiting = std::sync::atomic::AtomicBool::new(true);
        let (walk, how) = walks.walk_how(waiter, &exiting, std::time::Instant::now());
        assert_eq!((walk.is_none(), how), (true, super::How::NoneAtExit));
        assert_eq!(walks_taken_for(waiter.0), 0, "no walk at all");
    }

    /// The advisories of #207: at the exit, a refresh does not wait for
    /// the walk that a refresh of a child still running starts once the
    /// awaited walk ends; it folds the awaited walk while the next one is
    /// still in flight (independent verification of T3).
    #[cfg(target_os = "linux")]
    #[test]
    fn an_exiting_refresh_never_waits_for_the_next_walker() {
        let walks = std::sync::Arc::new(super::SharedWalks::default());
        walks.set_stuck_bound(Duration::from_secs(30));
        let other = omnifrons_app::ProcessId(u32::MAX - 1992);
        let waiter = omnifrons_app::ProcessId(u32::MAX - 1993);
        let next = omnifrons_app::ProcessId(u32::MAX - 1994);
        let not_before = std::time::Instant::now();
        let (holder, release, _hold) = hold_a_walk(&walks, other);
        let held = walks.lock().in_flight.map(|(started, _)| started);
        let (next_walked_tx, next_walked) = std::sync::mpsc::channel();
        let (next_release, next_release_rx) = std::sync::mpsc::channel::<()>();
        let _next_hold = super::register_hook(
            &super::HELD_WALKS,
            super::HeldWalk {
                pid: next.0,
                walked: next_walked_tx,
                release: next_release_rx,
                unwind: false,
            },
        );
        let exiting = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (got_tx, got) = std::sync::mpsc::channel();
        for (pid, flag) in [
            (waiter, std::sync::Arc::clone(&exiting)),
            (next, std::sync::Arc::default()),
        ] {
            let (walks, got_tx) = (std::sync::Arc::clone(&walks), got_tx.clone());
            let since = if pid == waiter {
                not_before
            } else {
                std::time::Instant::now()
            };
            std::thread::spawn(move || {
                let (walk, how) = walks.walk_how(pid, &flag, since);
                let _ = got_tx.send((pid, walk.map(|walk| walk.started), how));
            });
        }
        wait_for_queue(
            &walks,
            (2, true),
            "both refreshes must wait for the held walk",
        );
        walks.raise_exiting(&exiting);
        drop(release);
        holder.join().expect("the held walk must end");
        next_walked
            .recv_timeout(Duration::from_secs(10))
            .expect("the other refresh must take the next walk");
        let first = got
            .recv_timeout(Duration::from_secs(2))
            .expect("the exiting refresh must end while the next walk is held");
        drop(next_release);

        assert_eq!(first, (waiter, held, super::How::InFlightAtExit));
        assert_eq!(walks_taken_for(waiter.0), 0, "no walk of its own");
    }

    /// The advisories of #207: at the exit, an awaited walk that turns
    /// stuck yields no walk, and the refresh does not walk on its own past
    /// it as it would before the exit (independent verification of T3).
    #[cfg(target_os = "linux")]
    #[test]
    fn an_awaited_walk_stuck_at_the_exit_yields_no_walk() {
        let walks = std::sync::Arc::new(super::SharedWalks::default());
        walks.set_stuck_bound(Duration::from_millis(400));
        let other = omnifrons_app::ProcessId(u32::MAX - 1996);
        let waiter = omnifrons_app::ProcessId(u32::MAX - 1997);
        let not_before = std::time::Instant::now();
        let (holder, release, _hold) = hold_a_walk(&walks, other);
        let exiting = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (got_tx, got) = std::sync::mpsc::channel();
        {
            let (walks, exiting) = (
                std::sync::Arc::clone(&walks),
                std::sync::Arc::clone(&exiting),
            );
            std::thread::spawn(move || {
                let (walk, how) = walks.walk_how(waiter, &exiting, not_before);
                let _ = got_tx.send((walk.is_some(), how));
            });
        }
        wait_for_queue(&walks, (1, true), "the refresh must wait for the held walk");
        walks.raise_exiting(&exiting);
        // The held walk is released only after: the refresh ends at the
        // stuck bound, not when the walk does.
        let outcome = got
            .recv_timeout(Duration::from_secs(5))
            .expect("the refresh must end at the stuck bound");
        drop(release);
        holder.join().expect("the held walk must end");

        assert_eq!(outcome, (false, super::How::NoneAtExit));
        assert_eq!(walks_taken_for(waiter.0), 0, "no walk past the stuck walk");
    }

    /// The advisories of #207, end to end: a helper that left the group
    /// with `setsid` is sighted only by another child's walk, held across
    /// this child's exit while this child's refresh waits for it. Folded
    /// at the exit, that walk names the helper; a walk of the refresh's
    /// own, after the exit, could not have linked it to the child. The
    /// stuck bound is raised so that the held walk cannot look stuck
    /// before the exit: on a loaded host the exit can come more than the
    /// default 1 s after the walk is held, and the waiting refresh would
    /// then walk on its own after it.
    #[cfg(target_os = "linux")]
    #[test]
    fn another_childs_walk_in_flight_at_the_exit_names_an_escaped_helper() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.subsec_nanos());
        let mut cleanup = HeldWalkCleanup(
            std::env::temp_dir().join(format!(
                "omnifrons-shared-walk-{}-{nanos}",
                std::process::id()
            )),
            None,
        );
        std::fs::create_dir(&cleanup.0).expect("the scratch directory must be created");
        let (go, end) = (cleanup.0.join("go"), cleanup.0.join("end"));
        let script = "while [ ! -e \"$1\" ]; do sleep 0.01; done; \
                      setsid sleep 30 >/dev/null 2>&1 </dev/null & echo \"$!\"; \
                      while [ ! -e \"$2\" ]; do sleep 0.01; done; exit 0";
        let mut supervisor = TokioProcessSupervisor::build_with(None, HELD_WALK_PACING);
        let walks = std::sync::Arc::clone(&supervisor.inner.census_walks);
        // The held walk below must outlast this child's exit.
        walks.set_stuck_bound(Duration::from_secs(60));
        let spec = ProcessSpec::new("/bin/sh").with_args([
            "-c".to_owned(),
            script.to_owned(),
            "sh".to_owned(),
            go.to_str().expect("UTF-8 path").to_owned(),
            end.to_str().expect("UTF-8 path").to_owned(),
        ]);
        let id = supervisor.spawn(spec).expect("spawning sh must succeed");
        // Its child exits only once this test lets it.
        forget_exit_waits(id.0);
        let frames = supervisor.subscribe(id).expect("subscribe must succeed");

        // The first refresh, 1 s after the spawn census, walks for itself
        // and ends before the helper exists.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while walks_taken_for(id.0) < 1 || walks.queue() != (0, false) {
            assert!(std::time::Instant::now() < deadline, "no first refresh");
            std::thread::sleep(Duration::from_millis(1));
        }
        std::fs::write(&go, b"").expect("the go file must be written");
        let mut seen = Vec::new();
        let helper = loop {
            let frame = frames
                .recv_timeout(Duration::from_secs(10))
                .expect("the helper's pid must be printed");
            if let FramePayload::Text { text, .. } = &frame.payload
                && let Ok(pid) = text.trim().parse::<i32>()
            {
                break pid;
            }
            seen.push(frame);
        };
        cleanup.1 = Some(helper);
        // Another child's walk sights the helper and is held; the next
        // refresh, 1 s after the first, waits for it.
        let other = omnifrons_app::ProcessId(u32::MAX - 1981);
        let (holder, release, _hold) = hold_a_walk(&walks, other);
        wait_for_queue(
            &walks,
            (1, true),
            "the next refresh must wait for the held walk",
        );
        std::fs::write(&end, b"").expect("the end file must be written");
        wait_until_not_running(id.0, Duration::from_secs(2));
        wait_for_exit_wait(id.0);
        drop(release);
        holder.join().expect("the held walk must end");

        while let Ok(frame) = frames.recv_timeout(Duration::from_secs(10)) {
            seen.push(frame);
        }
        let texts = frame_texts(&seen);
        let note = format!(
            "descendant {helper} (sleep) left the run's process group and is still running"
        );
        assert!(texts.contains(&note), "frames: {texts:?}");
        assert_eq!(walks_taken_for(id.0), 1, "no walk of its own at the exit");
    }

    /// Holds `pid`'s reaper at the child's exit ([`super::HELD_EXITS`])
    /// until dropped, even on a failed assert.
    #[cfg(target_os = "linux")]
    struct HeldExit(u32);

    #[cfg(target_os = "linux")]
    impl HeldExit {
        /// Called before the child can exit: forgets any hold an earlier
        /// test's child with the same pid began.
        fn new(pid: u32) -> Self {
            super::REACHED_EXITS
                .lock()
                .expect("reached exits poisoned")
                .retain(|reached| *reached != pid);
            super::HELD_EXITS
                .lock()
                .expect("held exits poisoned")
                .push(pid);
            Self(pid)
        }

        /// Wait, at most 10 s, until the reaper is held at the exit.
        fn wait_until_reached(&self) {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !super::REACHED_EXITS
                .lock()
                .expect("reached exits poisoned")
                .contains(&self.0)
            {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the reaper must reach the child's exit"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    #[cfg(target_os = "linux")]
    impl Drop for HeldExit {
        fn drop(&mut self) {
            super::HELD_EXITS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .retain(|held| *held != self.0);
        }
    }

    /// Holds `pid`'s reaper inside its `children` critical section
    /// ([`super::HELD_REAPS`]) until dropped, even on a failed assert.
    #[cfg(target_os = "linux")]
    struct HeldReap(u32);

    #[cfg(target_os = "linux")]
    impl HeldReap {
        /// Called before the child can exit: forgets any hold an earlier
        /// test's child with the same pid began.
        fn new(pid: u32) -> Self {
            super::ONCE_REAPS
                .lock()
                .expect("once reaps poisoned")
                .retain(|armed| *armed != pid);
            super::CLAIMED_REAPS
                .lock()
                .expect("claimed reaps poisoned")
                .retain(|claimed| *claimed != pid);
            super::REACHED_REAPS
                .lock()
                .expect("reached reaps poisoned")
                .retain(|reached| *reached != pid);
            super::HELD_REAPS
                .lock()
                .expect("held reaps poisoned")
                .push(pid);
            Self(pid)
        }

        /// Keeps the hold for the first thread to reach it only; a later one
        /// passes it without waiting.
        fn once(self) -> Self {
            super::ONCE_REAPS
                .lock()
                .expect("once reaps poisoned")
                .push(self.0);
            self
        }

        /// Wait, at most 10 s, until the reaper is held before its reap.
        fn wait_until_reached(&self) {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !super::REACHED_REAPS
                .lock()
                .expect("reached reaps poisoned")
                .contains(&self.0)
            {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the reaper must reach its reap"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    #[cfg(target_os = "linux")]
    impl Drop for HeldReap {
        fn drop(&mut self) {
            super::ONCE_REAPS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .retain(|armed| *armed != self.0);
            super::CLAIMED_REAPS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .retain(|claimed| *claimed != self.0);
            super::HELD_REAPS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .retain(|held| *held != self.0);
        }
    }

    /// #297: a Stop that registers while the self-exit reaper is inside
    /// its critical section, past its `stopping` check and before the reap,
    /// must wait for the verdict the reaper then owes. The child exits by
    /// itself with a helper left in its group, so the settled verdict is
    /// orphan-risk/uncertain, not the bare reap's `Exited`. Before, `stop`
    /// looked at `settling` without `children`, found it empty, and took
    /// the reap-derived state the moment the reaper let go of `children`.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_stop_registered_inside_the_reapers_critical_section_waits_for_the_verdict() {
        /// Kills the child's process group when dropped, even on a failed
        /// assert, so none of its helpers outlives the test.
        struct KillGroupOnDrop(u32);
        impl Drop for KillGroupOnDrop {
            fn drop(&mut self) {
                let _ = nix::sys::signal::killpg(
                    nix::unistd::Pid::from_raw(i32::try_from(self.0).unwrap_or(i32::MAX)),
                    nix::sys::signal::Signal::SIGKILL,
                );
            }
        }
        /// Removes the go file when dropped, even on a failed assert.
        struct RemoveOnDrop(std::path::PathBuf);
        impl Drop for RemoveOnDrop {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        // A helper the census records and that ignores SIGTERM, then (past
        // the census) a second one it cannot have seen, then the exit. The
        // exit waits for the go file, which the test creates only once the
        // hold is in place, so a slow machine can never reap the child
        // before the hold.
        let script = "(trap '' TERM; exec sleep 5) >/dev/null 2>&1 </dev/null & \
                      exec 1>&- 2>&-; sleep 0.4; \
                      while [ ! -e \"$1\" ]; do sleep 0.01; done; \
                      (exec sleep 3) >/dev/null 2>&1 </dev/null & \
                      exit 0";
        let go = RemoveOnDrop(std::env::temp_dir().join(format!(
            "omnifrons-297-go-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |since| since.as_nanos())
        )));
        let go_arg = go.0.to_str().expect("a UTF-8 temporary path").to_owned();
        let mut supervisor = TokioProcessSupervisor::new();
        let stopping = std::sync::Arc::clone(&supervisor.inner.stopping);
        let id = supervisor
            .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", script, "sh", go_arg.as_str()]))
            .expect("spawning sh must succeed");
        let _group = KillGroupOnDrop(id.0);
        let hold = HeldReap::new(id.0);
        let frames = supervisor.subscribe(id).expect("subscribe must succeed");
        std::fs::write(&go.0, b"").expect("the go file");
        hold.wait_until_reached();

        let state = std::thread::scope(|scope| {
            let stopper = scope.spawn(|| {
                supervisor
                    .stop(id, Duration::from_secs(5))
                    .expect("stop must return a result")
            });
            // The Stop has registered once it is in `stopping`. A longer
            // pause only gives it time to reach its settle check, which
            // can turn a failure into a pass, never the reverse.
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !stopping.lock().expect("stopping poisoned").contains(&id) {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the stop must register"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            std::thread::sleep(Duration::from_millis(100));
            drop(hold);
            stopper.join().expect("the stop must not panic")
        });

        assert_eq!(
            state,
            ProcessTerminalState::OrphanRiskUncertain,
            "stop must report the settled verdict, not the bare reap"
        );
        assert_eq!(supervisor.observe(id), Some(ProcessStatus::Terminal(state)));
        drop(frames);
    }

    /// The `HeldReap` hold, taken by a stop at the start of its descendant
    /// sweep: the child is reaped, its entry carries the reap-derived
    /// state, and the settled state is not yet recorded (#314).
    ///
    /// Spawns a child that runs until stopped, with a frame receiver, and
    /// holds the stop sweep of its pid.
    #[cfg(target_os = "linux")]
    fn a_child_whose_stop_sweep_is_held() -> (
        TokioProcessSupervisor,
        omnifrons_app::ProcessId,
        std::sync::mpsc::Receiver<omnifrons_app::OutputFrame>,
        HeldReap,
    ) {
        let mut supervisor = TokioProcessSupervisor::new();
        let id = supervisor
            .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", "exec sleep 30"]))
            .expect("spawning sh must succeed");
        let hold = HeldReap::new(id.0);
        let frames = supervisor.subscribe(id).expect("subscribe must succeed");
        (supervisor, id, frames, hold)
    }

    /// #314: while a stop sweeps a reaped child's descendants, `observe`
    /// reports it as still running and finalizes nothing; the one `State`
    /// frame is the settled state `stop` returns. Before, `observe` saw
    /// `Terminal(reap-derived)` and sent the frame with it.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_observe_during_a_stops_sweep_reports_running_and_sends_no_frame() {
        let (supervisor, id, frames, hold) = a_child_whose_stop_sweep_is_held();
        let mut handle = supervisor.clone();
        let stop = std::thread::spawn(move || handle.stop(id, Duration::from_secs(5)));
        hold.wait_until_reached();

        assert_eq!(
            supervisor.observe(id),
            Some(ProcessStatus::Running),
            "a child whose stop is still sweeping is not yet terminal"
        );
        assert!(
            supervisor.running_ids().contains(&id),
            "running() must keep reporting it"
        );
        assert!(
            frames.try_recv().is_err(),
            "no frame may be sent before the stop's settled state"
        );

        drop(hold);
        let state = stop
            .join()
            .expect("the stop must not panic")
            .expect("stop must return a result");
        assert_eq!(
            supervisor.observe(id),
            Some(ProcessStatus::Terminal(state)),
            "after the stop, observe reports what it returned"
        );
        assert_eq!(
            drain_states(&frames),
            vec![state],
            "exactly one State frame, carrying the stop's state"
        );
    }

    /// #314: a second stop during the first's sweep waits for the settled
    /// state, as it does for the self-exit reaper's settle, and returns the
    /// same one instead of the reap-derived state recorded meanwhile.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_second_stop_during_a_stops_sweep_returns_the_settled_state() {
        let (supervisor, id, frames, hold) = a_child_whose_stop_sweep_is_held();
        let mut first = supervisor.clone();
        let first = std::thread::spawn(move || first.stop(id, Duration::from_secs(5)));
        hold.wait_until_reached();

        let (sender, receiver) = std::sync::mpsc::channel();
        let mut second = supervisor.clone();
        let second = std::thread::spawn(move || {
            let outcome = second.stop(id, Duration::from_secs(5));
            let _ = sender.send(());
            outcome
        });
        // A longer pause only gives the second stop time to return early,
        // which turns a failure into a pass, never the reverse.
        assert!(
            receiver.recv_timeout(Duration::from_millis(300)).is_err(),
            "the second stop returned before the first's settled state"
        );

        drop(hold);
        // Whichever stop sends the frame, `observe` reports the terminal
        // state from the moment it is out: the mark that deferred it is
        // cleared before the frame is sent.
        loop {
            match frames.recv_timeout(Duration::from_secs(10)) {
                Ok(frame) if matches!(frame.payload, FramePayload::State(_)) => {
                    assert!(
                        matches!(supervisor.observe(id), Some(ProcessStatus::Terminal(_))),
                        "observe still reports running after the State frame"
                    );
                    break;
                }
                Ok(_) => {}
                Err(error) => panic!("no State frame: {error}"),
            }
        }
        let first = first
            .join()
            .expect("the first stop must not panic")
            .expect("the first stop must return a result");
        let second = second
            .join()
            .expect("the second stop must not panic")
            .expect("the second stop must return a result");
        assert_eq!(second, first);
        assert!(drain_states(&frames).is_empty(), "exactly one State frame");
    }

    /// Pauses the first `stop` of `pid` after its census, before it signals
    /// the child ([`super::GATED_STOPS`]), until opened or dropped.
    #[cfg(target_os = "linux")]
    struct GatedStop(u32);

    #[cfg(target_os = "linux")]
    impl GatedStop {
        fn new(pid: u32) -> Self {
            super::HELD_STOPS
                .lock()
                .expect("held stops poisoned")
                .retain(|held| *held != pid);
            super::GATED_STOPS
                .lock()
                .expect("gated stops poisoned")
                .push(pid);
            Self(pid)
        }

        /// Wait, at most 10 s, until a stop is paused at the gate.
        fn wait_until_reached(&self) {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !super::HELD_STOPS
                .lock()
                .expect("held stops poisoned")
                .contains(&self.0)
            {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the stop must reach the gate"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        fn open(&self) {
            super::HELD_STOPS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .retain(|held| *held != self.0);
        }
    }

    #[cfg(target_os = "linux")]
    impl Drop for GatedStop {
        fn drop(&mut self) {
            self.open();
            super::GATED_STOPS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .retain(|armed| *armed != self.0);
        }
    }

    /// Parks the adopting stop of `pid` at the top of a round of
    /// `unix::settled_by_sweeper` ([`super::PARK_ADOPTERS`]) until released
    /// or dropped.
    #[cfg(target_os = "linux")]
    struct ParkedAdopter(u32);

    #[cfg(target_os = "linux")]
    impl ParkedAdopter {
        fn new(pid: u32) -> Self {
            super::PARKED_ADOPTERS
                .lock()
                .expect("parked adopters poisoned")
                .retain(|parked| *parked != pid);
            super::PARK_ADOPTERS
                .lock()
                .expect("park adopters poisoned")
                .push(pid);
            Self(pid)
        }

        /// Wait, at most 10 s, until an adopting stop is parked.
        fn wait_until_reached(&self) {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while !super::PARKED_ADOPTERS
                .lock()
                .expect("parked adopters poisoned")
                .contains(&self.0)
            {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the adopting stop must reach its parking round"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        fn release(&self) {
            super::PARKED_ADOPTERS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .retain(|parked| *parked != self.0);
        }
    }

    #[cfg(target_os = "linux")]
    impl Drop for ParkedAdopter {
        fn drop(&mut self) {
            self.release();
            super::PARK_ADOPTERS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .retain(|armed| *armed != self.0);
        }
    }

    /// #331: the opposite ordering of two stops of one id. Stop A registers
    /// first and is paused before it signals the child; stop B (not first)
    /// passes its wait before any mark exists, reaps the child and holds
    /// its sweep. A then finds the entry already `Terminal` and reaped
    /// nothing: it must wait for B's settled state instead of sweeping and
    /// recording its own, and must not clear the mark B set. Before, A
    /// returned at once and cleared B's mark, so `observe` reported the
    /// child terminal mid-sweep and the `State` frame carried A's verdict.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_first_stop_that_reaped_nothing_waits_for_the_stop_that_reaped_and_clears_nothing() {
        let (supervisor, id, frames, hold) = a_child_whose_stop_sweep_is_held();
        let hold = hold.once();
        let gate = GatedStop::new(id.0);
        let sweeping = std::sync::Arc::clone(&supervisor.inner);
        let marked = || {
            sweeping
                .sweeping
                .lock()
                .expect("sweeping poisoned")
                .get(&id)
                == Some(&crate::SweepPhase::Sweeping)
        };

        let (sender, receiver) = std::sync::mpsc::channel();
        let mut first = supervisor.clone();
        let first = std::thread::spawn(move || {
            let outcome = first.stop(id, Duration::from_secs(5));
            let _ = sender.send(());
            outcome
        });
        gate.wait_until_reached();
        let mut second = supervisor.clone();
        let second = std::thread::spawn(move || second.stop(id, Duration::from_secs(5)));
        hold.wait_until_reached();
        assert!(marked(), "the stop that reaped the child owns the mark");

        // A resumes: the child is already reaped, so its reap finds
        // `Terminal`. A longer pause only gives A time to return early,
        // which turns a failure into a pass, never the reverse.
        gate.open();
        assert!(
            receiver.recv_timeout(Duration::from_millis(300)).is_err(),
            "the first stop returned before the reaping stop's settled state"
        );
        assert!(marked(), "a stop that reaped nothing cleared the mark");
        assert_eq!(
            supervisor.observe(id),
            Some(ProcessStatus::Running),
            "the child is not terminal while the reaping stop sweeps"
        );
        assert!(
            frames.try_recv().is_err(),
            "no frame may be sent before the reaping stop's settled state"
        );

        drop(hold);
        let reaping = second
            .join()
            .expect("the reaping stop must not panic")
            .expect("the reaping stop must return a result");
        let waiting = first
            .join()
            .expect("the first stop must not panic")
            .expect("the first stop must return a result");
        assert_eq!(waiting, reaping, "the first stop returns the settled state");
        assert!(!marked(), "the reaping stop clears its mark");
        assert_eq!(
            supervisor.observe(id),
            Some(ProcessStatus::Terminal(reaping))
        );
        assert_eq!(
            drain_states(&frames),
            vec![reaping],
            "exactly one State frame, carrying the reaping stop's state"
        );
    }

    /// #331 R4-001: the stop that reaped the child unwinds during its sweep,
    /// so its mark ends without a settled state ever being recorded. A stop
    /// waiting on it must not take that for a settled state and return the
    /// bare reap: it sweeps and records itself, and the one `State` frame
    /// carries its state.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_stop_waiting_on_a_reaping_stop_that_unwinds_sweeps_and_records_itself() {
        let (supervisor, id, frames, hold) = a_child_whose_stop_sweep_is_held();
        let hold = hold.once();
        let gate = GatedStop::new(id.0);
        let mut first = supervisor.clone();
        let first = std::thread::spawn(move || first.stop(id, Duration::from_secs(5)));
        gate.wait_until_reached();
        let mut second = supervisor.clone();
        let second = std::thread::spawn(move || second.stop(id, Duration::from_secs(5)));
        hold.wait_until_reached();
        let _panics = super::register_hook(&super::PANICKING_SWEEPS, id.0);
        gate.open();

        drop(hold);
        assert!(
            second.join().is_err(),
            "the reaping stop must unwind in its sweep"
        );
        let state = first
            .join()
            .expect("the waiting stop must not panic")
            .expect("the waiting stop must return a result");
        // Before any `observe`, which would send the frame itself.
        assert_eq!(
            drain_states(&frames),
            vec![state],
            "exactly one State frame, sent by the stop that finished"
        );
        assert_eq!(supervisor.observe(id), Some(ProcessStatus::Terminal(state)));
    }

    /// #336 (1): the reaping stop unwinds in its sweep while another stop
    /// waits on it, and an `observe` runs in the window before the waiter's
    /// next poll (held open by parking the waiter). The entry then holds
    /// only the reap-derived state: `observe` must not finalize that as the
    /// child's settled state, and the waiter must not return it as one.
    /// Before, the guard's end left the bare state unmarked, so `observe`
    /// sent it in the `State` frame and the waiter returned it unswept.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_observe_between_an_unwound_sweep_and_the_waiters_poll_finalizes_no_bare_state() {
        let (supervisor, id, frames, hold) = a_child_whose_stop_sweep_is_held();
        let hold = hold.once();
        let gate = GatedStop::new(id.0);
        let mut first = supervisor.clone();
        let first = std::thread::spawn(move || first.stop(id, Duration::from_secs(5)));
        gate.wait_until_reached();
        let mut second = supervisor.clone();
        let second = std::thread::spawn(move || second.stop(id, Duration::from_secs(5)));
        hold.wait_until_reached();
        let _panics = super::register_hook(&super::PANICKING_SWEEPS, id.0);
        let parked = ParkedAdopter::new(id.0);
        gate.open();
        parked.wait_until_reached();

        // The waiter is parked and the owner still holds its sweep; the
        // owner now unwinds, and only then does the waiter go on.
        drop(hold);
        assert!(
            second.join().is_err(),
            "the reaping stop must unwind in its sweep"
        );
        let seen = supervisor.observe(id);
        parked.release();
        let waited = first
            .join()
            .expect("the waiting stop must not panic")
            .expect("the waiting stop must return a result");

        assert_eq!(
            seen,
            Some(ProcessStatus::Terminal(
                ProcessTerminalState::OrphanRiskUncertain
            )),
            "an unswept reap is never reported as the child's settled state"
        );
        assert_eq!(
            waited,
            ProcessTerminalState::OrphanRiskUncertain,
            "the waiting stop never returns the unswept reap as settled"
        );
        assert_eq!(
            supervisor.observe(id),
            Some(ProcessStatus::Terminal(
                ProcessTerminalState::OrphanRiskUncertain
            ))
        );
        assert_eq!(
            drain_states(&frames),
            vec![ProcessTerminalState::OrphanRiskUncertain],
            "exactly one State frame, and it is not the unswept reap"
        );
    }

    /// #336 (1), second half, and the documented retry (#336 item 2): a
    /// stop that unwinds in its sweep with no other stop around leaves the
    /// child `OrphanRiskUncertain` for `observe` and the one `State` frame,
    /// not the bare reap. A retried `stop` then reports that recorded state
    /// unchanged and sweeps nothing again (docs/target-architecture.md:
    /// "Otherwise Stop reports the recorded state unchanged").
    #[cfg(target_os = "linux")]
    #[test]
    fn a_stop_that_unwinds_in_its_sweep_leaves_orphan_risk_and_a_retry_does_not_sweep_again() {
        let mut supervisor = TokioProcessSupervisor::new();
        let id = supervisor
            .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", "exec sleep 30"]))
            .expect("spawning sh must succeed");
        let frames = supervisor.subscribe(id).expect("subscribe must succeed");
        super::SWEEP_CALLS
            .lock()
            .expect("sweep calls poisoned")
            .retain(|pid| *pid != id.0);
        let _panics = super::register_hook(&super::PANICKING_SWEEPS, id.0);
        let mut stopping = supervisor.clone();
        let unwound = std::thread::spawn(move || stopping.stop(id, Duration::from_secs(5)));
        assert!(unwound.join().is_err(), "the stop must unwind in its sweep");

        assert_eq!(
            supervisor.observe(id),
            Some(ProcessStatus::Terminal(
                ProcessTerminalState::OrphanRiskUncertain
            ))
        );
        assert_eq!(
            supervisor.stop(id, Duration::from_secs(5)),
            Ok(ProcessTerminalState::OrphanRiskUncertain),
            "a retry reports the recorded state"
        );
        assert_eq!(
            super::SWEEP_CALLS
                .lock()
                .expect("sweep calls poisoned")
                .iter()
                .filter(|pid| **pid == id.0)
                .count(),
            1,
            "the retry sweeps nothing again"
        );
        assert_eq!(
            drain_states(&frames),
            vec![ProcessTerminalState::OrphanRiskUncertain]
        );
    }

    /// #336 item 2, pinned: a run a stop settled as `OrphanRiskUncertain`
    /// through the ordinary path (a census walk left unfinished) answers a
    /// retried `stop` with that recorded state and sweeps nothing again.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_retried_stop_of_an_orphan_risk_run_answers_the_recorded_state_without_a_sweep() {
        let mut supervisor = TokioProcessSupervisor::new();
        let id = supervisor
            .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", "exec sleep 30"]))
            .expect("spawning sh must succeed");
        let frames = supervisor.subscribe(id).expect("subscribe must succeed");
        super::SWEEP_CALLS
            .lock()
            .expect("sweep calls poisoned")
            .retain(|pid| *pid != id.0);
        let name = format!(
            "{}-unfinished",
            std::thread::current()
                .name()
                .unwrap_or("t")
                .replace("::", "-")
        );
        let _seam = CensusSeamGuard::new(&name, super::CensusSeam::UnfinishedUnshared);
        let mut stopping = supervisor.clone();
        let first = std::thread::Builder::new()
            .name(name)
            .spawn(move || stopping.stop(id, Duration::from_secs(5)))
            .expect("spawn the stop thread")
            .join()
            .expect("the stop must not panic");
        assert_eq!(first, Ok(ProcessTerminalState::OrphanRiskUncertain));

        assert_eq!(
            supervisor.stop(id, Duration::from_secs(5)),
            Ok(ProcessTerminalState::OrphanRiskUncertain),
            "a retry answers the recorded state"
        );
        assert_eq!(
            supervisor.observe(id),
            Some(ProcessStatus::Terminal(
                ProcessTerminalState::OrphanRiskUncertain
            ))
        );
        assert_eq!(
            super::SWEEP_CALLS
                .lock()
                .expect("sweep calls poisoned")
                .iter()
                .filter(|pid| **pid == id.0)
                .count(),
            1,
            "the retry sweeps nothing again"
        );
        assert_eq!(
            drain_states(&frames),
            vec![ProcessTerminalState::OrphanRiskUncertain]
        );
    }

    /// #331 R3-001: the reaping stop finishes its whole stop before the
    /// first stop, which reaped nothing, resumes. The first stop returns
    /// the recorded state without sweeping or recording again.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_first_stop_resuming_after_the_reaping_stop_finished_sweeps_nothing() {
        let mut supervisor = TokioProcessSupervisor::new();
        let id = supervisor
            .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", "exec sleep 30"]))
            .expect("spawning sh must succeed");
        let frames = supervisor.subscribe(id).expect("subscribe must succeed");
        super::SWEEP_CALLS
            .lock()
            .expect("sweep calls poisoned")
            .retain(|pid| *pid != id.0);
        let gate = GatedStop::new(id.0);
        let mut first = supervisor.clone();
        let first = std::thread::spawn(move || first.stop(id, Duration::from_secs(5)));
        gate.wait_until_reached();

        let reaped = supervisor
            .clone()
            .stop(id, Duration::from_secs(5))
            .expect("the reaping stop must return a result");
        gate.open();
        let resumed = first
            .join()
            .expect("the first stop must not panic")
            .expect("the first stop must return a result");

        assert_eq!(resumed, reaped);
        assert_eq!(
            supervisor.observe(id),
            Some(ProcessStatus::Terminal(reaped))
        );
        assert_eq!(
            super::SWEEP_CALLS
                .lock()
                .expect("sweep calls poisoned")
                .iter()
                .filter(|pid| **pid == id.0)
                .count(),
            1,
            "the child is swept once, by the stop that reaped it"
        );
        assert_eq!(drain_states(&frames), vec![reaped]);
    }

    /// #336 (3): the `Confirmed` branch of the waiter's decision. As the test
    /// above, but nobody subscribes, so the output entry outlives the sent
    /// `State` frame and holds the confirmed state (with a subscriber the
    /// entry is gone, the `Gone` branch). The resuming stop adopts that
    /// state and sweeps nothing.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_first_stop_resuming_after_the_reaping_stop_finished_adopts_the_confirmed_state() {
        let mut supervisor = TokioProcessSupervisor::new();
        let id = supervisor
            .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", "exec sleep 30"]))
            .expect("spawning sh must succeed");
        super::SWEEP_CALLS
            .lock()
            .expect("sweep calls poisoned")
            .retain(|pid| *pid != id.0);
        let gate = GatedStop::new(id.0);
        let mut first = supervisor.clone();
        let first = std::thread::spawn(move || first.stop(id, Duration::from_secs(5)));
        gate.wait_until_reached();

        let reaped = supervisor
            .clone()
            .stop(id, Duration::from_secs(5))
            .expect("the reaping stop must return a result");
        assert_eq!(
            crate::output_capture::frame_settled(&supervisor.inner.outputs, id),
            crate::output_capture::FrameSettled::Confirmed(reaped),
            "without a subscriber the output entry keeps the confirmed state"
        );
        gate.open();
        let resumed = first
            .join()
            .expect("the first stop must not panic")
            .expect("the first stop must return a result");

        assert_eq!(resumed, reaped);
        assert_eq!(
            supervisor.observe(id),
            Some(ProcessStatus::Terminal(reaped))
        );
        assert_eq!(
            super::SWEEP_CALLS
                .lock()
                .expect("sweep calls poisoned")
                .iter()
                .filter(|pid| **pid == id.0)
                .count(),
            1,
            "the child is swept once, by the stop that reaped it"
        );
    }

    /// #331 R3-002: the reaping stop's sweep outlasts the waiting stop's
    /// `settle_wait`. The waiter answers `OrphanRiskUncertain` (not proven
    /// yet) and records and sends nothing; `observe` keeps reporting
    /// `Running` until the reaping stop records, and the one `State` frame
    /// carries its state.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_stop_that_outwaits_the_reaping_stops_sweep_answers_uncertain_and_records_nothing() {
        let pacing = ReapPacing {
            settle_wait: Duration::from_millis(50),
            ..SHORT
        };
        let mut supervisor = TokioProcessSupervisor::build_with(None, pacing);
        let id = supervisor
            .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", "exec sleep 30"]))
            .expect("spawning sh must succeed");
        let hold = HeldReap::new(id.0).once();
        let frames = supervisor.subscribe(id).expect("subscribe must succeed");
        let gate = GatedStop::new(id.0);
        let mut first = supervisor.clone();
        let first = std::thread::spawn(move || first.stop(id, Duration::from_secs(5)));
        gate.wait_until_reached();
        let mut second = supervisor.clone();
        let second = std::thread::spawn(move || second.stop(id, Duration::from_secs(5)));
        hold.wait_until_reached();

        gate.open();
        let waited = first
            .join()
            .expect("the waiting stop must not panic")
            .expect("the waiting stop must return a result");
        assert_eq!(waited, ProcessTerminalState::OrphanRiskUncertain);
        assert_eq!(supervisor.observe(id), Some(ProcessStatus::Running));
        assert!(
            frames.try_recv().is_err(),
            "the waiting stop must not send the frame"
        );

        drop(hold);
        let reaping = second
            .join()
            .expect("the reaping stop must not panic")
            .expect("the reaping stop must return a result");
        assert_eq!(
            supervisor.observe(id),
            Some(ProcessStatus::Terminal(reaping))
        );
        assert_eq!(drain_states(&frames), vec![reaping]);
    }

    /// Registers a [`super::CensusSeam`] for a thread name until dropped.
    #[cfg(target_os = "linux")]
    struct CensusSeamGuard(String);

    #[cfg(target_os = "linux")]
    impl CensusSeamGuard {
        fn new(thread: &str, seam: super::CensusSeam) -> Self {
            super::CENSUS_SEAMS
                .lock()
                .expect("census seams poisoned")
                .push((thread.to_owned(), seam));
            Self(thread.to_owned())
        }
    }

    #[cfg(target_os = "linux")]
    impl Drop for CensusSeamGuard {
        fn drop(&mut self) {
            super::CENSUS_SEAMS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .retain(|(thread, _)| *thread != self.0);
        }
    }

    /// Kills a helper by pid when dropped, even on a failed assert.
    #[cfg(target_os = "linux")]
    struct KillHelper(u32);

    #[cfg(target_os = "linux")]
    impl Drop for KillHelper {
        fn drop(&mut self) {
            if let Ok(pid) = i32::try_from(self.0) {
                let _ = nix::sys::signal::kill(
                    nix::unistd::Pid::from_raw(pid),
                    nix::sys::signal::Signal::SIGKILL,
                );
            }
        }
    }

    /// Whether `/proc/<pid>` is gone or a zombie (nothing left running).
    #[cfg(target_os = "linux")]
    fn not_running(pid: u32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat")).map_or(true, |stat| {
            stat.rsplit(')')
                .next()
                .is_some_and(|rest| rest.trim_start().starts_with('Z'))
        })
    }

    /// How [`two_stops`] arranges its two concurrent stops.
    #[cfg(target_os = "linux")]
    struct TwoStops {
        /// What happens to stop A's census (A registers first and pauses).
        a: super::CensusSeam,
        /// What happens to stop B's census (B reaps and sweeps).
        b: super::CensusSeam,
        /// How many `setsid` helpers the child has.
        helpers: usize,
        /// A test-sized census bound, if any.
        bound: Option<usize>,
        /// At least this many helpers must be gone once both stops return.
        dead: usize,
    }

    /// Two concurrent stops of one child that has `setsid` helpers (which
    /// no `killpg` reaches). Stop A pauses before signalling; stop B reaps
    /// the child and sweeps while A waits. The stops run on threads named
    /// after the calling test, so no two tests share a census seam. Returns
    /// once both have returned, with the supervisor, the id and the
    /// verdicts `[A, B]`.
    #[cfg(target_os = "linux")]
    fn two_stops(
        config: &TwoStops,
    ) -> (
        TokioProcessSupervisor,
        omnifrons_app::ProcessId,
        [ProcessTerminalState; 2],
    ) {
        let prefix = std::thread::current()
            .name()
            .unwrap_or("t")
            .replace("::", "-");
        let file =
            std::env::temp_dir().join(format!("sso5-helper-{}-{prefix}", std::process::id()));
        let starts = "setsid sleep 30 & echo $! >> FILE; ".repeat(config.helpers);
        let script = format!("{starts}exec sleep 30").replace("FILE", &file.display().to_string());
        let mut supervisor = match config.bound {
            Some(census_bound) => TokioProcessSupervisor::build_with(
                None,
                ReapPacing {
                    census_bound,
                    ..SHORT
                },
            ),
            None => TokioProcessSupervisor::new(),
        };
        let id = supervisor
            .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", &script]))
            .expect("spawning sh must succeed");
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let pids = loop {
            assert!(
                std::time::Instant::now() < deadline,
                "the helpers never wrote their pids"
            );
            let pids: Vec<u32> = std::fs::read_to_string(&file)
                .unwrap_or_default()
                .lines()
                .filter_map(|line| line.trim().parse().ok())
                .collect();
            if pids.len() == config.helpers {
                break pids;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        let _ = std::fs::remove_file(&file);
        let _kills: Vec<KillHelper> = pids.iter().map(|pid| KillHelper(*pid)).collect();
        // Keyed by this child's pid, which no other live test shares.
        let hold = HeldReap::new(id.0).once();
        let gate = GatedStop::new(id.0);
        let (name_a, name_b) = (format!("{prefix}-a"), format!("{prefix}-b"));
        let _seam_b = CensusSeamGuard::new(&name_b, config.b);
        let _seam_a = CensusSeamGuard::new(&name_a, config.a);
        let spawn_stop = |name: &str| {
            let mut handle = supervisor.clone();
            std::thread::Builder::new()
                .name(name.to_owned())
                .spawn(move || handle.stop(id, Duration::from_secs(5)))
                .expect("spawn the stop thread")
        };
        let a = spawn_stop(&name_a);
        gate.wait_until_reached();
        let b = spawn_stop(&name_b);
        hold.wait_until_reached();
        gate.open();
        drop(hold);
        let states = [a, b].map(|stop| {
            stop.join()
                .expect("a stop must not panic")
                .expect("a stop must return a result")
        });
        let end = std::time::Instant::now() + Duration::from_secs(5);
        let gone = || pids.iter().filter(|pid| not_running(**pid)).count();
        while gone() < config.dead && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            gone() >= config.dead,
            "{} of {} helpers outlived both stops, which reported {states:?}",
            pids.len() - gone(),
            pids.len()
        );
        (supervisor, id, states)
    }

    /// The common arrangement: one helper, which must die.
    #[cfg(target_os = "linux")]
    fn two_stops_one_of_which_sighted_a_helper(
        a: super::CensusSeam,
        helper_dies: bool,
    ) -> (
        TokioProcessSupervisor,
        omnifrons_app::ProcessId,
        [ProcessTerminalState; 2],
    ) {
        two_stops(&TwoStops {
            a,
            b: super::CensusSeam::Blind,
            helpers: 1,
            bound: None,
            dead: usize::from(helper_dies),
        })
    }

    /// #337 (Codex P1): stop A sights a session-escaped helper, stop B's
    /// census misses it and B reaps first. B's sweep covers the union of
    /// both stops' sightings, so A adopting B's verdict leaves nothing
    /// running behind it. Before, B swept only its own snapshot and A
    /// adopted a clean verdict while the helper lived on.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_reaping_stops_sweep_covers_the_census_of_a_concurrent_stop() {
        let (supervisor, id, [adopter, owner]) =
            two_stops_one_of_which_sighted_a_helper(super::CensusSeam::Uncovered, true);
        assert_eq!(adopter, owner, "A's sightings are in B's sweep");
        assert_eq!(supervisor.observe(id), Some(ProcessStatus::Terminal(owner)));
        assert!(
            supervisor
                .inner
                .censuses
                .lock()
                .expect("censuses poisoned")
                .is_empty(),
            "no contribution outlives the stops that made it"
        );
    }

    /// #337: a stop whose census the owner never read (it was taken after
    /// the owner's union) covers its own sightings after adopting the
    /// owner's verdict, and returns the owner's state once they are gone.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_stop_adopting_a_verdict_sweeps_the_sightings_the_owner_never_read() {
        let (supervisor, id, [adopter, owner]) =
            two_stops_one_of_which_sighted_a_helper(super::CensusSeam::Unshared, true);
        assert_eq!(adopter, owner);
        assert_eq!(supervisor.observe(id), Some(ProcessStatus::Terminal(owner)));
    }

    /// #337: an adopting stop that cannot prove its own sightings gone
    /// answers `OrphanRiskUncertain`, and the entry keeps that worse
    /// verdict, so a later `observe` does not report the owner's clean one.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_adopter_that_cannot_prove_its_sightings_gone_downgrades_the_entry() {
        let (supervisor, id, [adopter, owner]) =
            two_stops_one_of_which_sighted_a_helper(super::CensusSeam::Unproven, false);
        assert_eq!(adopter, ProcessTerminalState::OrphanRiskUncertain);
        assert_ne!(owner, ProcessTerminalState::OrphanRiskUncertain);
        assert_eq!(
            supervisor.observe(id),
            Some(ProcessStatus::Terminal(
                ProcessTerminalState::OrphanRiskUncertain
            ))
        );
    }

    /// #337 P2: a concurrent stop's census is unavailable. The union keeps
    /// the owner's valid snapshot sweepable (the helper dies) and only the
    /// verdict is forced to `OrphanRiskUncertain`.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_unavailable_census_beside_a_valid_one_still_sweeps_and_is_never_clean() {
        let (supervisor, id, [adopter, owner]) = two_stops(&TwoStops {
            a: super::CensusSeam::Unavailable,
            b: super::CensusSeam::Normal,
            helpers: 1,
            bound: None,
            dead: 1,
        });
        let uncertain = ProcessTerminalState::OrphanRiskUncertain;
        assert_eq!((adopter, owner), (uncertain, uncertain));
        assert_eq!(
            supervisor.observe(id),
            Some(ProcessStatus::Terminal(uncertain))
        );
    }

    /// #337 P2: the union exceeds a test-sized bound. It sweeps up to the
    /// bound, the owner's own sightings first, and the verdict is not clean.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_union_past_the_bound_sweeps_up_to_it_and_is_never_clean() {
        let (supervisor, id, [adopter, owner]) = two_stops(&TwoStops {
            a: super::CensusSeam::Uncovered,
            b: super::CensusSeam::Normal,
            helpers: 2,
            bound: Some(1),
            dead: 1,
        });
        let uncertain = ProcessTerminalState::OrphanRiskUncertain;
        assert_eq!((adopter, owner), (uncertain, uncertain));
        assert_eq!(
            supervisor.observe(id),
            Some(ProcessStatus::Terminal(uncertain))
        );
    }

    /// #337 P2: an adopter whose census walk was left unfinished, and whose
    /// contribution the owner never read, answers `OrphanRiskUncertain`
    /// although the owner settled clean, and the entry keeps it.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_adopter_with_an_unfinished_walk_never_returns_the_owners_clean_verdict() {
        let (supervisor, id, [adopter, owner]) = two_stops(&TwoStops {
            a: super::CensusSeam::UnfinishedUnshared,
            b: super::CensusSeam::Normal,
            helpers: 1,
            bound: None,
            dead: 1,
        });
        let uncertain = ProcessTerminalState::OrphanRiskUncertain;
        assert_eq!(adopter, uncertain);
        assert_ne!(owner, uncertain);
        assert_eq!(
            supervisor.observe(id),
            Some(ProcessStatus::Terminal(uncertain))
        );
    }

    /// #337 P2: the unfinished walk travels with the shared sightings, so
    /// the owner's settle is not clean either when the contribution is read.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_unfinished_walk_in_a_shared_contribution_makes_the_owners_verdict_uncertain() {
        let (supervisor, id, [adopter, owner]) = two_stops(&TwoStops {
            a: super::CensusSeam::Unfinished,
            b: super::CensusSeam::Normal,
            helpers: 1,
            bound: None,
            dead: 1,
        });
        let uncertain = ProcessTerminalState::OrphanRiskUncertain;
        assert_eq!((adopter, owner), (uncertain, uncertain));
        assert_eq!(
            supervisor.observe(id),
            Some(ProcessStatus::Terminal(uncertain))
        );
    }

    /// #314 verifier B1: a stop of a child that is already terminal only
    /// returns the recorded state, so no concurrent `observe` may ever go
    /// back from `Terminal` to `Running` meanwhile.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_stop_of_a_terminal_child_never_makes_observe_report_running_again() {
        let mut supervisor = TokioProcessSupervisor::new();
        let id = supervisor
            .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", "exec sleep 30"]))
            .expect("spawning sh must succeed");
        let state = supervisor
            .stop(id, Duration::from_secs(5))
            .expect("stop must return a result");
        assert_eq!(supervisor.observe(id), Some(ProcessStatus::Terminal(state)));

        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut handle = supervisor.clone();
        let flag = std::sync::Arc::clone(&done);
        let stops = std::thread::spawn(move || {
            for _ in 0..3000 {
                assert_eq!(handle.stop(id, Duration::from_secs(5)), Ok(state));
            }
            flag.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        let mut polls = 0_u32;
        while !done.load(std::sync::atomic::Ordering::SeqCst) {
            assert_eq!(
                supervisor.observe(id),
                Some(ProcessStatus::Terminal(state)),
                "observe flapped back to running after {polls} polls"
            );
            polls += 1;
        }
        stops.join().expect("the stops must not panic");
    }

    /// A stop of a child with no descendants still sends its `State` frame
    /// exactly once, with the state it returns.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_stop_without_descendants_sends_its_state_frame_once() {
        let mut supervisor = TokioProcessSupervisor::new();
        let id = supervisor
            .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", "exec sleep 30"]))
            .expect("spawning sh must succeed");
        let frames = supervisor.subscribe(id).expect("subscribe must succeed");

        let state = supervisor
            .stop(id, Duration::from_secs(5))
            .expect("stop must return a result");

        assert_eq!(supervisor.observe(id), Some(ProcessStatus::Terminal(state)));
        assert_eq!(drain_states(&frames), vec![state]);
    }

    /// #199: a Stop that lands after the child exited on its own, before
    /// the self-exit reaper reaped it, sweeps a helper that left the group
    /// with `setsid` and that the reaper's census sighted while the child
    /// lived. Stop's own census, of the zombie child, can link no
    /// descendant to it: the kernel reparented them at the exit.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_stop_between_a_self_exit_and_its_reap_sweeps_an_escaped_helper() {
        /// The helper, killed when dropped, even on a failed assert.
        struct KillOnDrop(Option<i32>);
        impl Drop for KillOnDrop {
            fn drop(&mut self) {
                if let Some(helper) = self.0 {
                    let _ = nix::sys::signal::kill(
                        nix::unistd::Pid::from_raw(helper),
                        nix::sys::signal::Signal::SIGKILL,
                    );
                }
            }
        }
        let mut supervisor = TokioProcessSupervisor::new();
        let id = supervisor
            .spawn(ProcessSpec::new("/bin/sh").with_args([
                "-c",
                "setsid sleep 30 >/dev/null 2>&1 </dev/null & echo \"$!\"; sleep 1; exit 0",
            ]))
            .expect("spawning sh must succeed");
        // The child exits 1 s after its spawn, past several census refreshes.
        let hold = HeldExit::new(id.0);
        let frames = supervisor.subscribe(id).expect("subscribe must succeed");
        let mut cleanup = KillOnDrop(None);
        let mut seen = Vec::new();
        let helper = loop {
            let frame = frames
                .recv_timeout(Duration::from_secs(10))
                .expect("the helper's pid must be printed");
            if let FramePayload::Text { text, .. } = &frame.payload
                && let Ok(pid) = text.trim().parse::<i32>()
            {
                break pid;
            }
            seen.push(frame);
        };
        cleanup.0 = Some(helper);
        hold.wait_until_reached();

        let state = supervisor
            .stop(id, Duration::from_secs(2))
            .expect("stop must return a result");
        drop(hold);

        let helper_pid = u32::try_from(helper).expect("a pid is positive");
        wait_until_not_running(helper_pid, Duration::from_millis(500));
        assert!(
            !running(helper_pid),
            "stop reported {state:?} while the escaped helper {helper} kept running"
        );
        assert_eq!(state, ProcessTerminalState::Exited { code: Some(0) });
        assert_eq!(supervisor.observe(id), Some(ProcessStatus::Terminal(state)));
        while let Ok(frame) = frames.recv_timeout(Duration::from_secs(10)) {
            seen.push(frame);
        }
        assert_eq!(
            seen.last().map(|frame| &frame.payload),
            Some(&FramePayload::State(state)),
            "the final frame must carry the state stop returned"
        );
    }

    /// A child that spawns a `setsid` helper, the helper's pid, and the
    /// census refresh of the child that sighted it, held in flight (see
    /// [`exiting_child_with_a_helper_in_a_held_walk`]).
    #[cfg(target_os = "linux")]
    struct HeldHelperScenario {
        /// Ends the held walk when sent to or dropped. First, so that it is
        /// dropped before the supervisor, whose runtime waits for the held
        /// walk's blocking task at its own drop.
        release: std::sync::mpsc::Sender<()>,
        supervisor: TokioProcessSupervisor,
        id: omnifrons_app::ProcessId,
        frames: std::sync::mpsc::Receiver<omnifrons_app::OutputFrame>,
        /// The scratch directory and the helper, cleaned up when dropped.
        cleanup: HeldWalkCleanup,
        /// The hold on the child's walk and on its reaper at the exit.
        _hold: super::HookRegistration<super::HeldWalk>,
        _reaper_hold: Option<HeldExit>,
    }

    #[cfg(target_os = "linux")]
    impl HeldHelperScenario {
        /// Let the child exit, and wait until it is a zombie.
        fn exit_the_child(&self) {
            std::fs::write(self.cleanup.0.join("end"), b"").expect("the end file must be written");
            wait_until_not_running(self.id.0, Duration::from_secs(5));
            assert!(
                !running(self.id.0),
                "the child must have exited, awaiting its reap"
            );
        }

        fn helper(&self) -> u32 {
            u32::try_from(self.cleanup.1.expect("the helper is known")).expect("a pid is positive")
        }
    }

    /// A child that forks a `setsid` helper and, once told, exits by itself;
    /// its census refresh that follows the fork reads `/proc` (so it sights
    /// the helper, a descendant of the live child) and is held in flight.
    /// With `hold_reaper`, the reaper is also held once it has read the
    /// exit, so that a Stop reaps.
    #[cfg(target_os = "linux")]
    fn exiting_child_with_a_helper_in_a_held_walk(
        pacing: ReapPacing,
        name: &str,
        hold_reaper: bool,
    ) -> HeldHelperScenario {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.subsec_nanos());
        let mut cleanup = HeldWalkCleanup(
            std::env::temp_dir().join(format!("omnifrons-{name}-{}-{nanos}", std::process::id())),
            None,
        );
        std::fs::create_dir(&cleanup.0).expect("the scratch directory must be created");
        let (go, end) = (cleanup.0.join("go"), cleanup.0.join("end"));
        let script = "while [ ! -e \"$1\" ]; do sleep 0.01; done; \
                      setsid sleep 30 >/dev/null 2>&1 </dev/null & echo \"$!\"; \
                      while [ ! -e \"$2\" ]; do sleep 0.01; done; exit 0";
        let mut supervisor = TokioProcessSupervisor::build_with(None, pacing);
        let walks = std::sync::Arc::clone(&supervisor.inner.census_walks);
        let id = supervisor
            .spawn(ProcessSpec::new("/bin/sh").with_args([
                "-c".to_owned(),
                script.to_owned(),
                "sh".to_owned(),
                go.to_str().expect("UTF-8 path").to_owned(),
                end.to_str().expect("UTF-8 path").to_owned(),
            ]))
            .expect("spawning sh must succeed");
        super::PROC_WALKS
            .lock()
            .expect("walk counter poisoned")
            .retain(|walker| *walker != id.0);
        super::STOP_WAITS
            .lock()
            .expect("stop wait counter poisoned")
            .retain(|waited| *waited != id.0);
        let reaper_hold = hold_reaper.then(|| HeldExit::new(id.0));
        let frames = supervisor.subscribe(id).expect("subscribe must succeed");
        // The first refresh walks for itself and ends before the helper
        // exists, so the held one below is the only walk that sights it.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while walks_taken_for(id.0) < 1 || walks.queue() != (0, false) {
            assert!(std::time::Instant::now() < deadline, "no first refresh");
            std::thread::sleep(Duration::from_millis(1));
        }
        std::fs::write(&go, b"").expect("the go file must be written");
        cleanup.1 = Some(loop {
            let frame = frames
                .recv_timeout(Duration::from_secs(10))
                .expect("the helper's pid must be printed");
            if let FramePayload::Text { text, .. } = &frame.payload
                && let Ok(pid) = text.trim().parse::<i32>()
            {
                break pid;
            }
        });
        // The next refresh reads `/proc` with the helper alive, then waits.
        let (walked_tx, walked) = std::sync::mpsc::channel();
        let (release, release_rx) = std::sync::mpsc::channel::<()>();
        let hold = super::register_hook(
            &super::HELD_WALKS,
            super::HeldWalk {
                pid: id.0,
                walked: walked_tx,
                release: release_rx,
                unwind: false,
            },
        );
        walked
            .recv_timeout(Duration::from_secs(10))
            .expect("a refresh must walk and be held");
        HeldHelperScenario {
            supervisor,
            id,
            frames,
            release,
            cleanup,
            _hold: hold,
            _reaper_hold: reaper_hold,
        }
    }

    /// Wait, at most 10 s, until `stop` of `pid` waits for the census
    /// refresh in flight.
    #[cfg(target_os = "linux")]
    fn wait_for_stop_wait(pid: u32) {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !super::STOP_WAITS
            .lock()
            .expect("stop wait counter poisoned")
            .contains(&pid)
        {
            assert!(
                std::time::Instant::now() < deadline,
                "stop must wait for the refresh in flight"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// S2: a Stop that lands after the child exited on its own, while a
    /// census refresh that sighted a `setsid` helper is still in flight,
    /// waits for that walk and sweeps what it sighted. Before, it took the
    /// census the walk had not published yet, found no helper and reported
    /// a clean exit while the helper lived.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_stop_after_a_self_exit_waits_for_the_walk_in_flight_and_sweeps_what_it_sighted() {
        let mut scenario = exiting_child_with_a_helper_in_a_held_walk(
            HELD_WALK_PACING,
            "stop-waits-for-walk",
            true,
        );
        scenario.exit_the_child();
        let id = scenario.id;
        // Released once the Stop waits for it.
        let release = std::mem::replace(&mut scenario.release, std::sync::mpsc::channel().0);
        let releaser = std::thread::spawn(move || {
            wait_for_stop_wait(id.0);
            drop(release);
        });

        let state = scenario
            .supervisor
            .stop(id, Duration::from_secs(2))
            .expect("stop must return a result");
        releaser.join().expect("the release must end");

        let helper = scenario.helper();
        wait_until_not_running(helper, Duration::from_millis(500));
        assert!(
            !running(helper),
            "stop reported {state:?} while the escaped helper {helper} kept running"
        );
        assert_eq!(state, ProcessTerminalState::Exited { code: Some(0) });
        assert_eq!(
            scenario.supervisor.observe(id),
            Some(ProcessStatus::Terminal(state))
        );
    }

    /// S2: a walk still in flight past the bound is not waited for any
    /// longer: the Stop reports orphan-risk/uncertain, never a clean exit,
    /// since that walk may be the only one that sighted a helper.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_stop_after_a_self_exit_with_a_walk_stuck_past_the_bound_is_uncertain() {
        const WAIT: Duration = Duration::from_millis(300);
        let pacing = ReapPacing {
            in_flight_wait: WAIT,
            ..HELD_WALK_PACING
        };
        let mut scenario =
            exiting_child_with_a_helper_in_a_held_walk(pacing, "stop-walk-stuck", true);
        scenario.exit_the_child();
        let id = scenario.id;

        let stopped = std::time::Instant::now();
        let state = scenario
            .supervisor
            .stop(id, Duration::from_secs(2))
            .expect("stop must return a result");
        let waited = stopped.elapsed();
        // The walk is released only now: it was still in flight at the bound.
        drop(std::mem::replace(
            &mut scenario.release,
            std::sync::mpsc::channel().0,
        ));

        assert_eq!(state, ProcessTerminalState::OrphanRiskUncertain);
        assert!(
            waited >= WAIT,
            "stop must wait for the walk for the bound, not {waited:?}"
        );
        assert_eq!(
            scenario.supervisor.observe(id),
            Some(ProcessStatus::Terminal(state))
        );
        let mut last = None;
        while let Ok(frame) = scenario.frames.recv_timeout(Duration::from_secs(10)) {
            last = Some(frame.payload);
        }
        assert_eq!(
            last,
            Some(FramePayload::State(state)),
            "the final frame must carry the state stop returned"
        );
    }

    /// The wait for a walk in flight is charged to the Stop's own deadline:
    /// a Stop given no time does not wait for the walk at all, and reports
    /// orphan-risk/uncertain rather than a clean exit.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_stop_with_no_deadline_does_not_wait_for_the_walk_and_is_uncertain() {
        const WAIT: Duration = Duration::from_millis(1500);
        let pacing = ReapPacing {
            in_flight_wait: WAIT,
            ..HELD_WALK_PACING
        };
        let mut scenario =
            exiting_child_with_a_helper_in_a_held_walk(pacing, "stop-no-deadline", true);
        scenario.exit_the_child();
        let id = scenario.id;

        let stopped = std::time::Instant::now();
        let state = scenario
            .supervisor
            .stop(id, Duration::ZERO)
            .expect("stop must return a result");
        let waited = stopped.elapsed();
        drop(std::mem::replace(
            &mut scenario.release,
            std::sync::mpsc::channel().0,
        ));

        assert_eq!(state, ProcessTerminalState::OrphanRiskUncertain);
        assert!(
            waited < WAIT,
            "a Stop with no deadline must not wait for the walk, it waited {waited:?}"
        );
    }

    /// S2: the reaper that drops a walk still in flight at the child's exit
    /// settles orphan-risk/uncertain, and the run's `State` frame says so.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_reaper_dropping_a_walk_in_flight_at_the_exit_settles_uncertain() {
        let pacing = ReapPacing {
            in_flight_wait: Duration::from_millis(300),
            ..HELD_WALK_PACING
        };
        let scenario =
            exiting_child_with_a_helper_in_a_held_walk(pacing, "reaper-drops-walk", false);
        scenario.exit_the_child();

        // The walk stays held for the whole run: the reaper drops it.
        let mut last = None;
        while let Ok(frame) = scenario.frames.recv_timeout(Duration::from_secs(10)) {
            let ended = matches!(frame.payload, FramePayload::State(_));
            last = Some(frame.payload);
            if ended {
                break;
            }
        }
        assert_eq!(
            last,
            Some(FramePayload::State(
                ProcessTerminalState::OrphanRiskUncertain
            )),
            "the run must end uncertain, not as a clean exit"
        );
        assert_eq!(
            scenario.supervisor.observe(scenario.id),
            Some(ProcessStatus::Terminal(
                ProcessTerminalState::OrphanRiskUncertain
            ))
        );
    }

    /// #199 (verification B1): the census a Stop folds in holds every walk
    /// that ended before the Stop read it, one the reaper has not adopted
    /// yet included. The reaper adopts a walk at its next poll, up to a
    /// poll interval after the walk ended (250 ms in the child's first
    /// minute while the output is open, 2 s after), and a Stop that landed
    /// in between missed a helper only that walk sighted.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_stop_right_after_the_exit_sweeps_a_helper_only_an_unadopted_walk_sighted() {
        // One poll a second while the output is open, each with a refresh:
        // the walk that sights the helper ends long before the next poll.
        let pacing = ReapPacing {
            slow_poll: Duration::from_secs(1),
            census_refresh: Duration::ZERO,
            ..HELD_WALK_PACING
        };
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.subsec_nanos());
        let mut cleanup = HeldWalkCleanup(
            std::env::temp_dir().join(format!(
                "omnifrons-unadopted-walk-{}-{nanos}",
                std::process::id()
            )),
            None,
        );
        std::fs::create_dir(&cleanup.0).expect("the scratch directory must be created");
        let (go, end) = (cleanup.0.join("go"), cleanup.0.join("end"));
        // `sleep 5` keeps the output open past the exit, so the readers'
        // end does not wake the reaper before its next poll.
        let script = "while [ ! -e \"$1\" ]; do sleep 0.01; done; \
                      setsid sleep 30 >/dev/null 2>&1 </dev/null & echo \"$!\"; \
                      sleep 5 </dev/null & \
                      while [ ! -e \"$2\" ]; do sleep 0.01; done; exit 0";
        let mut supervisor = TokioProcessSupervisor::build_with(None, pacing);
        let walks = std::sync::Arc::clone(&supervisor.inner.census_walks);
        let id = supervisor
            .spawn(ProcessSpec::new("/bin/sh").with_args([
                "-c".to_owned(),
                script.to_owned(),
                "sh".to_owned(),
                go.to_str().expect("UTF-8 path").to_owned(),
                end.to_str().expect("UTF-8 path").to_owned(),
            ]))
            .expect("spawning sh must succeed");
        super::PROC_WALKS
            .lock()
            .expect("walk counter poisoned")
            .retain(|walker| *walker != id.0);
        // Should the reaper's next poll still come between the exit and the
        // Stop, it waits at the exit, so it is the Stop that reaps.
        let hold = HeldExit::new(id.0);
        let frames = supervisor.subscribe(id).expect("subscribe must succeed");
        // The helper is forked only once a walk has ended, so the walks
        // the reaper adopts at its next poll cannot have sighted it.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while walks_taken_for(id.0) < 1 || walks.queue() != (0, false) {
            assert!(std::time::Instant::now() < deadline, "no first refresh");
            std::thread::sleep(Duration::from_millis(1));
        }
        std::fs::write(&go, b"").expect("the go file must be written");
        let helper = loop {
            let frame = frames
                .recv_timeout(Duration::from_secs(10))
                .expect("the helper's pid must be printed");
            if let FramePayload::Text { text, .. } = &frame.payload
                && let Ok(pid) = text.trim().parse::<i32>()
            {
                break pid;
            }
        };
        cleanup.1 = Some(helper);

        // A walk taken from now on started after the helper existed; wait
        // until one has ended, then let the child exit and stop it at once.
        let before = walks_taken_for(id.0);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while walks_taken_for(id.0) <= before || walks.queue() != (0, false) {
            assert!(
                std::time::Instant::now() < deadline,
                "a walk must sight the helper"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        std::fs::write(&end, b"").expect("the end file must be written");
        wait_until_not_running(id.0, Duration::from_secs(2));
        let state = supervisor
            .stop(id, Duration::from_secs(2))
            .expect("stop must return a result");
        drop(hold);

        let helper_pid = u32::try_from(helper).expect("a pid is positive");
        wait_until_not_running(helper_pid, Duration::from_millis(500));
        assert!(
            !running(helper_pid),
            "stop reported {state:?} while the escaped helper {helper} kept running"
        );
        assert_eq!(state, ProcessTerminalState::Exited { code: Some(0) });
    }

    /// #197 (verification B1): a refresh folds only a walk that started at
    /// or after the refresh was requested. A walk that finished just before,
    /// however recent, is taken again: reusing one up to an interval old
    /// let a child's newest walk be nearly two intervals old at its exit,
    /// and a descendant that left the group in that time went unseen.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_refresh_never_folds_a_walk_that_started_before_it_was_requested() {
        let walks = super::SharedWalks::default();
        let id = omnifrons_app::ProcessId(u32::MAX - 197);
        let first = walks.walk(id);
        std::thread::sleep(Duration::from_millis(10));
        let second = walks.walk(id);
        assert!(
            second.started > first.started,
            "a walk that finished before the request was folded again"
        );
    }

    /// #197 (native review of the shared walk): a refresh that waited for
    /// another child's walk keeps this child's cadence. The next refresh is
    /// timed from when this one was requested, not from when its own walk
    /// could start: timed from the walk, it came later by the wait, and
    /// with a poll as long as the refresh interval the child refreshed only
    /// every other poll.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_refresh_that_waited_for_another_walk_keeps_the_childs_cadence() {
        // The wait is shorter than the period, so the refresh that waited
        // ends before the next is due; the bound below leaves half the wait
        // on each side, 300 ms, for a loaded host.
        const PERIOD: Duration = Duration::from_secs(1);
        const WAIT: Duration = Duration::from_millis(600);
        let pacing = ReapPacing {
            census_refresh: PERIOD,
            ..HELD_WALK_PACING
        };
        let mut supervisor = TokioProcessSupervisor::build_with(None, pacing);
        let id = supervisor
            .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", "sleep 10"]))
            .expect("spawning sh must succeed");
        let takes = || {
            super::CENSUS_TAKES
                .lock()
                .expect("census counter poisoned")
                .iter()
                .filter(|pid| **pid == id.0)
                .count()
        };
        // Wait for more than `after` censuses of this child, and return
        // when the last one began.
        let next_take = |after: usize| {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while takes() <= after {
                assert!(std::time::Instant::now() < deadline, "no census refresh");
                std::thread::sleep(Duration::from_millis(1));
            }
            std::time::Instant::now()
        };
        // The spawn census, then the first refresh: the walk below starts
        // just after it, so the next refresh is requested while it is held.
        next_take(1);
        let other = omnifrons_app::ProcessId(u32::MAX - 1970);
        let (walked_tx, walked) = std::sync::mpsc::channel();
        let (release, release_rx) = std::sync::mpsc::channel::<()>();
        let _hold = super::register_hook(
            &super::HELD_WALKS,
            super::HeldWalk {
                pid: other.0,
                walked: walked_tx,
                release: release_rx,
                unwind: false,
            },
        );
        let walks = std::sync::Arc::clone(&supervisor.inner.census_walks);
        // About one period old when the next refresh is requested.
        walks.set_stuck_bound(Duration::from_secs(60));
        let holder = std::thread::spawn(move || drop(walks.walk(other)));
        walked
            .recv_timeout(Duration::from_secs(10))
            .expect("the other walk must be held");
        let requested = next_take(2);
        std::thread::sleep(WAIT);
        drop(release);
        holder.join().expect("the other walk must end");
        let again = next_take(3);
        let _ = supervisor.stop(id, Duration::from_secs(5));

        let gap = again - requested;
        assert!(
            gap < PERIOD + WAIT / 2,
            "the refresh after one that waited {WAIT:?} for another walk came \
             {gap:?} after it, not one period ({PERIOD:?}) after"
        );
    }

    /// A pacing whose reaper never polls again after its first attempt.
    const NEVER_POLLS: ReapPacing = ReapPacing {
        fast_poll: Duration::from_secs(3600),
        fast_window: Duration::from_secs(3600),
        slow_poll: Duration::from_secs(3600),
        slow_window: Duration::from_secs(7200),
        idle_poll: Duration::from_secs(3600),
        census_refresh: Duration::from_secs(3600),
        census_idle_refresh: Duration::from_secs(3600),
        census_bound: super::CENSUS_SIGHTINGS_BOUND,
        exit_grace: Duration::from_secs(2),
        stall_grace: Duration::from_millis(300),
        settle_wait: Duration::from_secs(5),
        in_flight_wait: super::IN_FLIGHT_REFRESH_WAIT,
    };

    /// S18: past the limit after which `observe` stops deferring to a
    /// stalled reaper, `live_count` agrees with it: a child that exited is
    /// not live, though nothing reaped it yet. Off Linux the exit cannot be
    /// peeked without reaping it, so the child still counts as running.
    #[test]
    fn live_count_stops_deferring_to_a_stalled_reaper_as_observe_does() {
        let mut supervisor = TokioProcessSupervisor::build_with(None, NEVER_POLLS);
        let id = supervisor
            .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", "exec 1>&- 2>&-; exec sleep 2"]))
            .expect("spawn");
        std::thread::sleep(Duration::from_secs(3));
        let live = supervisor.live_count();
        assert_eq!(
            supervisor.observe(id),
            Some(ProcessStatus::Terminal(ProcessTerminalState::Exited {
                code: Some(0)
            }))
        );
        let unpeekable = usize::from(!cfg!(target_os = "linux"));
        assert_eq!(live, unpeekable, "live as observe says, where it can");
    }

    #[test]
    fn observe_stops_deferring_to_a_reaper_that_never_polls() {
        let mut supervisor = TokioProcessSupervisor::build_with(None, NEVER_POLLS);
        // Output closes at once and the reaper's first attempt finds the
        // child alive; the child exits by itself a moment later, after which
        // the stalled reaper never looks again.
        let spec = ProcessSpec::new("/bin/sh").with_args(["-c", "exec 1>&- 2>&-; exec sleep 2"]);
        let id = supervisor.spawn(spec).expect("spawning sh must succeed");
        let frames = supervisor.subscribe(id).expect("subscribe must succeed");

        let claim_end = std::time::Instant::now() + Duration::from_secs(5);
        while super::output_capture::reaper_claim(&supervisor.inner.outputs, id).is_none() {
            assert!(
                std::time::Instant::now() < claim_end,
                "the reaper never claimed the child"
            );
            std::thread::sleep(Duration::from_millis(20));
        }

        let end = std::time::Instant::now() + NEVER_POLLS.stall_grace + Duration::from_secs(5);
        let mut expired = false;
        let status = loop {
            let status = supervisor.observe(id);
            // Read while the entry exists: the final frame removes it.
            expired |= super::output_capture::deferral_expired(&supervisor.inner.outputs, id);
            match status {
                Some(ProcessStatus::Running) if std::time::Instant::now() < end => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                other => break other,
            }
        };
        assert_eq!(
            status,
            Some(ProcessStatus::Terminal(ProcessTerminalState::Exited {
                code: Some(0)
            }))
        );
        assert!(expired, "observe never logged the stalled reaper");
        let exited = ProcessTerminalState::Exited { code: Some(0) };
        assert_eq!(drain_states(&frames), vec![exited]);
    }

    #[test]
    fn observe_takes_over_a_settle_that_outlasts_the_settle_wait() {
        let pacing = ReapPacing {
            settle_wait: Duration::from_millis(50),
            ..SHORT
        };
        let mut supervisor = TokioProcessSupervisor::build_with(None, pacing);
        // A self-exit settle sweeps nothing, so this one is held for 300 ms
        // (`HELD_SETTLES`), well past the 50 ms settle wait. Both helpers
        // stay in the group, so the settled verdict is
        // `OrphanRiskUncertain`, unlike the reap-derived `Exited` that
        // `observe` reports on taking over.
        let script = "(trap '' TERM; exec sleep 3) >/dev/null 2>&1 </dev/null & \
                      exec 1>&- 2>&-; sleep 0.2; \
                      (exec sleep 2) >/dev/null 2>&1 </dev/null & exit 0";
        let spec = ProcessSpec::new("/bin/sh").with_args(["-c", script]);
        let id = supervisor.spawn(spec).expect("spawning sh must succeed");
        // Registered while the child still sleeps its 0.2 s: before its settle.
        let _held = super::register_hook(&super::HELD_SETTLES, (id.0, Duration::from_millis(300)));
        let frames = supervisor.subscribe(id).expect("subscribe must succeed");

        let exited = ProcessTerminalState::Exited { code: Some(0) };
        let end = std::time::Instant::now() + Duration::from_secs(2);
        while supervisor.observe(id) != Some(ProcessStatus::Terminal(exited)) {
            assert!(std::time::Instant::now() < end, "observe never took over");
            std::thread::sleep(Duration::from_millis(5));
        }
        // The reaper's late verdict is discarded: the state never changes.
        let end = std::time::Instant::now() + Duration::from_millis(600);
        while std::time::Instant::now() < end {
            assert_eq!(
                supervisor.observe(id),
                Some(ProcessStatus::Terminal(exited))
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(drain_states(&frames), vec![exited]);
    }

    #[test]
    fn the_census_is_not_retaken_forever_for_a_child_that_lives_on() {
        let mut supervisor = TokioProcessSupervisor::build_with(None, SHORT);
        let spec = ProcessSpec::new("/bin/sh").with_args(["-c", "exec 1>&- 2>&-; exec sleep 1"]);
        let id = supervisor.spawn(spec).expect("spawning sh must succeed");
        let frames = supervisor.subscribe(id).expect("subscribe must succeed");
        // The child outlives `SHORT`'s slow window many times over, and the
        // census refresh interval (1 s) exceeds that window: one census at
        // the start, none in the idle phase (a walk inside the slow window
        // needs the last one to be `census_refresh` old). The second walk
        // the bound allows is not this child's: `CENSUS_TAKES` is shared by
        // every unit test in this process, so a pid recycled from an earlier
        // test's child adds that child's walks.
        let _ = frames.recv_timeout(Duration::from_secs(10));
        let takes = super::CENSUS_TAKES
            .lock()
            .expect("census counter poisoned")
            .iter()
            .filter(|pid| **pid == id.0)
            .count();
        assert!(
            takes <= 2,
            "census taken {takes} times for one long-lived child"
        );
    }

    /// The verifier's probe c6, scaled down: a child that ran many
    /// short-lived processes, every one finished before it exits cleanly,
    /// must still end `Exited`. Only descendants alive at once count against
    /// the census bound; here a walk every 10 ms over 300 short `sleep`s,
    /// ten at a time, sights far more of them than the lowered bound of 32.
    #[cfg(target_os = "linux")]
    #[test]
    fn many_finished_descendants_never_exhaust_the_census_bound() {
        let pacing = ReapPacing {
            census_refresh: Duration::from_millis(10),
            slow_window: Duration::from_secs(60),
            census_bound: 32,
            ..SHORT
        };
        let mut supervisor = TokioProcessSupervisor::build_with(None, pacing);
        let script = "i=0; while [ \"$i\" -lt 300 ]; do sleep 0.05 & i=$((i+1)); \
                      if [ $((i % 10)) -eq 0 ]; then wait; fi; done; wait; exit 0";
        let spec = ProcessSpec::new("/bin/sh").with_args(["-c", script]);
        let id = supervisor.spawn(spec).expect("spawning sh must succeed");
        let frames = supervisor.subscribe(id).expect("subscribe must succeed");

        let end = std::time::Instant::now() + Duration::from_secs(20);
        let state = loop {
            let left = end.saturating_duration_since(std::time::Instant::now());
            match frames.recv_timeout(left) {
                Ok(frame) => {
                    if let FramePayload::State(state) = frame.payload {
                        break Some(state);
                    }
                }
                Err(_) => break None,
            }
        };
        let walks = super::CENSUS_TAKES
            .lock()
            .expect("census counter poisoned")
            .iter()
            .filter(|pid| **pid == id.0)
            .count();
        assert!(
            walks > 20,
            "only {walks} census walks: the probe saw too little"
        );
        assert_eq!(state, Some(ProcessTerminalState::Exited { code: Some(0) }));
    }

    #[test]
    fn observe_keeps_deferring_to_a_healthy_slow_reaper() {
        // A reaper polling every 200 ms outlives `stall_grace` (500 ms).
        let pacing = ReapPacing {
            idle_poll: Duration::from_millis(200),
            stall_grace: Duration::from_millis(500),
            ..SHORT
        };
        let mut supervisor = TokioProcessSupervisor::build_with(None, pacing);
        let spec = ProcessSpec::new("/bin/sh").with_args(["-c", "exec 1>&- 2>&-; exec sleep 1.5"]);
        let id = supervisor.spawn(spec).expect("spawning sh must succeed");
        let _frames = supervisor.subscribe(id).expect("subscribe must succeed");
        let outputs = supervisor.inner.outputs.clone();
        while super::output_capture::reaper_claim(&outputs, id).is_none() {
            std::thread::sleep(Duration::from_millis(5));
        }
        let (watch, end) = (Duration::from_millis(1200), Duration::from_secs(4));
        let began = std::time::Instant::now();
        let status = loop {
            let status = supervisor.observe(id);
            if status != Some(ProcessStatus::Running) || began.elapsed() > end {
                break status;
            }
            if began.elapsed() < watch {
                assert!(super::output_capture::reaper_claim(&outputs, id).is_some());
                assert!(!super::output_capture::deferral_expired(&outputs, id));
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        let exited = ProcessTerminalState::Exited { code: Some(0) };
        assert_eq!(status, Some(ProcessStatus::Terminal(exited)));
    }

    /// The first `State` frame the receiver yields within `within`.
    fn first_state(
        frames: &std::sync::mpsc::Receiver<omnifrons_app::OutputFrame>,
        within: Duration,
    ) -> Option<ProcessTerminalState> {
        let end = std::time::Instant::now() + within;
        loop {
            let left = end.saturating_duration_since(std::time::Instant::now());
            match frames.recv_timeout(left) {
                Ok(frame) => {
                    if let FramePayload::State(state) = frame.payload {
                        return Some(state);
                    }
                }
                Err(_) => return None,
            }
        }
    }

    /// #197 (R3-001): how long `observe` keeps reporting `Running` after a
    /// self-exit, with the reaper holding its claim from spawn. Here every
    /// poll is an idle one (`slow_window` is zero) and a backgrounded
    /// `sleep` keeps the output open past the grace, so the run spends the
    /// whole of both: `observe` must turn terminal within `idle_poll` plus
    /// `exit_grace` (300 ms each) of the exit, plus a slack for the
    /// verdict's census walk and for scheduling. The bound is stated where
    /// the deferral is implemented, in `observe`.
    #[test]
    fn observe_turns_terminal_within_a_poll_and_the_grace_of_a_self_exit() {
        let pacing = ReapPacing {
            fast_window: Duration::ZERO,
            slow_window: Duration::ZERO,
            idle_poll: Duration::from_millis(300),
            exit_grace: Duration::from_millis(300),
            ..SHORT
        };
        let mut supervisor = TokioProcessSupervisor::build_with(None, pacing);
        // The child exits after 0.5 s; its `sleep 3` holds stdout for 3 s.
        let spec = ProcessSpec::new("/bin/sh").with_args(["-c", "sleep 3 & sleep 0.5; exit 0"]);
        let spawned = std::time::Instant::now();
        let id = supervisor.spawn(spec).expect("spawning sh must succeed");
        let _frames = supervisor.subscribe(id).expect("subscribe must succeed");

        let exit_at = Duration::from_millis(500);
        let slack = Duration::from_secs(1);
        let bound = exit_at + pacing.idle_poll + pacing.exit_grace + slack;
        let status = loop {
            let status = supervisor.observe(id);
            if status != Some(ProcessStatus::Running) || spawned.elapsed() > bound {
                break status;
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(
            matches!(status, Some(ProcessStatus::Terminal(_))),
            "observe still reported {status:?} {:?} after the spawn, past the \
             exit at about {exit_at:?} plus a poll and the grace",
            spawned.elapsed()
        );
        // The reader outlasted the grace, so the run cannot be proven clean.
        assert_eq!(
            status,
            Some(ProcessStatus::Terminal(
                ProcessTerminalState::OrphanRiskUncertain
            ))
        );
        // Stop the lingering `sleep 3` through its recorded group rather
        // than leave it to outlive the test.
        let _ = supervisor.stop(id, Duration::from_secs(2));
    }

    /// #192: a reaper task that ends without reaping (here it panics) gives
    /// its claim back, so `observe` confirms the exit itself as soon as the
    /// child exits, instead of deferring until `stall_grace` (30 s here) and
    /// then logging a stalled reaper.
    #[test]
    fn a_reaper_that_panics_hands_the_reap_back_at_once() {
        let pacing = ReapPacing {
            stall_grace: Duration::from_secs(30),
            ..SHORT
        };
        let mut supervisor = TokioProcessSupervisor::build_with(None, pacing);
        let spec = ProcessSpec::new("/bin/sh").with_args(["-c", "exec 1>&- 2>&-; exec sleep 1"]);
        let id = supervisor.spawn(spec).expect("spawning sh must succeed");
        // The reaper panics at its next poll, while the child still sleeps.
        let _panics = super::register_hook(&super::PANICKING_REAPERS, id.0);
        let frames = supervisor.subscribe(id).expect("subscribe must succeed");

        // The child exits after 1 s; 5 s is far short of the stall grace.
        let end = std::time::Instant::now() + Duration::from_secs(5);
        let mut expired = false;
        let status = loop {
            let status = supervisor.observe(id);
            // Read while the entry exists: the final frame removes it.
            expired |= super::output_capture::deferral_expired(&supervisor.inner.outputs, id);
            match status {
                Some(ProcessStatus::Running) if std::time::Instant::now() < end => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                other => break other,
            }
        };
        let exited = ProcessTerminalState::Exited { code: Some(0) };
        assert_eq!(status, Some(ProcessStatus::Terminal(exited)));
        assert!(!expired, "observe waited out a reaper that no longer ran");
        assert_eq!(drain_states(&frames), vec![exited]);
    }

    /// #192: the settled verdict leaves `settling` before its `State` frame
    /// is sent, so a consumer that calls `observe` on receiving the frame
    /// sees that same state, even while the reaper task is slow to end
    /// (held 2 s here, after the verdict is recorded).
    #[test]
    fn observe_reports_the_settled_state_once_its_frame_arrives() {
        let mut supervisor = TokioProcessSupervisor::build_with(None, SHORT);
        let spec =
            ProcessSpec::new("/bin/sh").with_args(["-c", "exec 1>&- 2>&-; sleep 0.2; exit 0"]);
        let id = supervisor.spawn(spec).expect("spawning sh must succeed");
        // Registered while the child still sleeps its 0.2 s: before its reap.
        let _held = super::register_hook(&super::HELD_REAPER_ENDS, (id.0, Duration::from_secs(2)));
        let frames = supervisor.subscribe(id).expect("subscribe must succeed");

        let exited = ProcessTerminalState::Exited { code: Some(0) };
        assert_eq!(first_state(&frames, Duration::from_secs(10)), Some(exited));
        assert_eq!(
            supervisor.observe(id),
            Some(ProcessStatus::Terminal(exited))
        );
    }

    /// #192: a census task that fails (here it panics) leaves the census
    /// unavailable instead of walking `/proc` again inline, on the runtime
    /// thread its own doc keeps procfs walks off.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_failed_census_task_is_unavailable_and_never_retaken_inline() {
        // Never a live pid (`pid_max` is far lower), so no other test uses it.
        let id = omnifrons_app::ProcessId(u32::MAX - 192);
        let _fails = super::register_hook(&super::FAILING_CENSUSES, id.0);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a current-thread runtime must build");
        let census = runtime.block_on(super::take_census_blocking(id));
        assert!(matches!(
            census,
            super::Census::Unavailable(super::descendants::Unproven::CensusTaskFailed)
        ));
        let walks = super::CENSUS_TAKES
            .lock()
            .expect("census counter poisoned")
            .iter()
            .filter(|pid| **pid == id.0)
            .count();
        assert_eq!(
            walks, 1,
            "the census was walked again after its task failed"
        );
    }

    /// PR #198 (Codex P2), end to end: a run's reaper ends (its
    /// `ClaimRelease` drops) only after the run's pid came back for a new
    /// run, whose channel and claim sit under the same id. The old
    /// reaper's release must leave the new claim alone. The reaper's end is
    /// held (`HELD_REAPER_ENDS`) so the new claim lands first.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_old_reapers_end_leaves_the_claim_of_a_run_that_reused_its_pid() {
        let mut supervisor = TokioProcessSupervisor::new();
        let spec =
            ProcessSpec::new("/bin/sh").with_args(["-c", "exec 1>&- 2>&-; sleep 0.2; exit 0"]);
        let id = supervisor.spawn(spec).expect("spawning sh must succeed");
        // Both registered while the child still sleeps its 0.2 s: before its
        // reap, and before its reaper can have ended.
        super::forget_reaper_end(id);
        let _held =
            super::register_hook(&super::HELD_REAPER_ENDS, (id.0, Duration::from_millis(500)));
        let frames = supervisor.subscribe(id).expect("subscribe must succeed");
        assert!(first_state(&frames, Duration::from_secs(10)).is_some());

        // The old reaper now waits out its held end, its guard still alive.
        // The pid comes back: a new run's channel and claim, same id.
        let outputs = std::sync::Arc::clone(&supervisor.inner.outputs);
        let (state, _new_handles) = super::output_capture::new_channel(1);
        outputs.lock().expect("outputs poisoned").insert(id, state);
        assert!(super::output_capture::claim_reap(&outputs, id).is_some());
        // Otherwise the old release ran first and this test proves nothing.
        assert!(
            !super::reaper_ended(id),
            "the old reaper ended before the new claim was taken"
        );

        // Wait for the old reaper's end: its guard has dropped by then.
        let end = std::time::Instant::now() + Duration::from_secs(10);
        while !super::reaper_ended(id) {
            assert!(
                std::time::Instant::now() < end,
                "the old reaper never ended"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        super::forget_reaper_end(id);
        let survived = super::output_capture::reaper_claim(&outputs, id).is_some();
        outputs.lock().expect("outputs poisoned").remove(&id);
        assert!(
            survived,
            "the old reaper's release cleared the new run's claim"
        );
    }

    /// #198 review (R3-001): a test's hook entry leaves its table when the
    /// test's registration drops, so a recycled pid never inherits it.
    #[test]
    fn a_hook_registration_is_removed_when_it_drops() {
        // Never a live pid, so no other test registers it.
        let pid = u32::MAX - 198;
        let registered = || {
            super::PANICKING_REAPERS
                .lock()
                .expect("panicking reapers poisoned")
                .contains(&pid)
        };
        {
            let _panics = super::register_hook(&super::PANICKING_REAPERS, pid);
            assert!(registered());
        }
        assert!(!registered(), "the hook outlived its registration");
    }
}

#[cfg(all(test, unix))]
mod terminal_registry_tests {
    use std::path::PathBuf;
    use std::time::{Duration, Instant};

    use omnifrons_app::harness_adapter::{EnvPlan, LaunchPlan, TransportClass};
    use omnifrons_app::{
        ExecHandle, FramePayload, ProcessOutput, ProcessTerminalState, StdinPlan, WorkspaceRoot,
    };
    use omnifrons_domain::scope::ScopeMode;
    use omnifrons_domain::terminal_input::{TerminalInput, TypedLine};

    use super::TokioProcessSupervisor;

    /// The registry holds the master only weakly: while the run lives its
    /// entry reaches the master, and once the run is terminal and its
    /// reader has ended the entry no longer upgrades -- the master was
    /// closed, not kept open by the registry.
    #[test]
    fn the_registry_never_keeps_a_master_open() {
        let mut supervisor = TokioProcessSupervisor::new();
        let plan = LaunchPlan {
            argv: vec!["-c".to_string(), "read line".to_string()],
            env: EnvPlan::new(&[]).expect("an empty declared-key list is never secret-shaped"),
            cwd: WorkspaceRoot::new(std::env::temp_dir()).expect("the temp dir is a directory"),
            stdin: StdinPlan::Null,
            prompt: None,
            scope_mode: ScopeMode::Advisory,
            transport: TransportClass::Pty,
            output_dir: None,
        };
        let shell = std::fs::File::open("/bin/sh").expect("/bin/sh must open");
        let id = supervisor
            .spawn_approved(ExecHandle::File(shell), PathBuf::from("/bin/sh"), &plan)
            .expect("spawning sh on the PTY path must succeed");
        let frames = supervisor.subscribe(id).expect("subscribe must succeed");
        let is_live = || {
            supervisor
                .inner
                .terminals
                .lock()
                .expect("terminals mutex poisoned")
                .get(&id)
                .is_some_and(super::pty::TerminalEntry::is_live)
        };
        assert!(is_live(), "a live run's terminal must be registered");

        // The line ends `read`, and the shell exits on its own.
        let input = TerminalInput::Line(TypedLine::new("done").expect("a typeable line"));
        let delivered = tokio::runtime::Builder::new_current_thread()
            .build()
            .expect("a current-thread runtime must build")
            .block_on(supervisor.send_input(id, &input));
        assert_eq!(delivered, Ok(()));

        let state = loop {
            match frames.recv_timeout(Duration::from_secs(20)) {
                Ok(frame) => {
                    if let FramePayload::State(state) = frame.payload {
                        break state;
                    }
                }
                Err(error) => panic!("no state frame: {error}"),
            }
        };
        assert_eq!(state, ProcessTerminalState::Exited { code: Some(0) });

        // The reader drops its master just after the final frame goes out.
        let deadline = Instant::now() + Duration::from_secs(10);
        while is_live() {
            assert!(Instant::now() < deadline, "the master is still open");
            std::thread::sleep(Duration::from_millis(10));
        }
        let entry_upgrades = supervisor
            .inner
            .terminals
            .lock()
            .expect("terminals mutex poisoned")
            .get(&id)
            .and_then(super::pty::TerminalEntry::upgrade)
            .is_some();
        assert!(!entry_upgrades, "a closed master must never upgrade");
    }
}

/// `ProcessId` is the OS pid, so a retired run's id can come back as a live
/// run's: the live run must never be evicted by the retired one's record
/// (#320).
#[cfg(all(test, unix))]
mod terminal_order_tests {
    use std::time::Duration;

    use omnifrons_app::{
        ProcessId, ProcessSpec, ProcessStatus, ProcessSupervisor, ProcessTerminalState,
    };

    use super::{
        MAX_RETAINED_TERMINAL_CHILDREN, TokioProcessSupervisor, Tracked, insert_spawned,
        record_terminal_order,
    };

    /// Ids no real run holds, one per terminal transition.
    fn transitions() -> impl Iterator<Item = ProcessId> {
        (0..MAX_RETAINED_TERMINAL_CHILDREN).map(|n| {
            ProcessId(u32::MAX - u32::try_from(n).expect("the retention cap fits in a u32"))
        })
    }

    fn spawn_sleeper(supervisor: &mut TokioProcessSupervisor) -> ProcessId {
        supervisor
            .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", "exec sleep 30"]))
            .expect("spawning sh must succeed")
    }

    fn stop_and_check(supervisor: &mut TokioProcessSupervisor, id: ProcessId) {
        let state = supervisor
            .stop(id, Duration::from_secs(5))
            .expect("the live run must still be known");
        assert!(matches!(
            state,
            ProcessTerminalState::Exited { .. } | ProcessTerminalState::Killed
        ));
    }

    /// A record of the id left in `terminal_order` (as a retired run of the
    /// same pid leaves one) must not evict the live run when it reaches the
    /// front.
    #[test]
    fn a_stale_record_never_evicts_a_live_run_that_reused_its_pid() {
        let mut supervisor = TokioProcessSupervisor::new();
        let id = spawn_sleeper(&mut supervisor);
        supervisor
            .inner
            .terminal_order
            .lock()
            .expect("terminal_order poisoned")
            .push_back(id);

        for fake in transitions() {
            record_terminal_order(
                &supervisor.inner.children,
                &supervisor.inner.terminal_order,
                fake,
            );
        }

        assert_eq!(
            supervisor.observe(id),
            Some(ProcessStatus::Running),
            "the live run must survive the retired run's eviction"
        );
        stop_and_check(&mut supervisor, id);
    }

    /// Inserting a spawned entry over a retained one purges the id from
    /// `terminal_order`, so the order holds each live id at most once and
    /// the replaced run's slot cannot come due for the live one.
    #[test]
    fn a_spawn_purges_the_retired_runs_record_of_its_id() {
        let mut supervisor = TokioProcessSupervisor::new();
        let id = spawn_sleeper(&mut supervisor);
        let live: Tracked = supervisor
            .inner
            .children
            .lock()
            .expect("children poisoned")
            .remove(&id)
            .expect("the spawned entry must be tracked");
        supervisor
            .inner
            .terminal_order
            .lock()
            .expect("terminal_order poisoned")
            .push_back(id);

        insert_spawned(
            &supervisor.inner.children,
            &supervisor.inner.terminal_order,
            id,
            live,
        );

        assert!(
            !supervisor
                .inner
                .terminal_order
                .lock()
                .expect("terminal_order poisoned")
                .contains(&id),
            "a live id must not stay in terminal_order"
        );
        for fake in transitions() {
            record_terminal_order(
                &supervisor.inner.children,
                &supervisor.inner.terminal_order,
                fake,
            );
        }
        assert_eq!(supervisor.observe(id), Some(ProcessStatus::Running));
        stop_and_check(&mut supervisor, id);
    }
}

/// A panic while one of the supervisor's tables is locked poisons that
/// lock. Every later call recovers the table (each one is only ever
/// written in place, so nothing is lost) instead of panicking, so a
/// running child can still be observed and stopped, and its run still
/// ends with its state.
#[cfg(all(test, unix))]
mod poisoned_lock_tests {
    use std::sync::Mutex;
    use std::sync::mpsc::Receiver;
    use std::time::Duration;

    use omnifrons_app::{
        FramePayload, OutputFrame, ProcessOutput, ProcessSpec, ProcessStatus, ProcessSupervisor,
        ProcessTerminalState,
    };

    use super::TokioProcessSupervisor;

    const DEADLINE: Duration = Duration::from_secs(5);

    /// Poison `mutex`: a thread takes it and panics while holding it. The
    /// self-exit reaper, which polls some of these tables while the child
    /// runs, may recover the lock and clear its flag at once: the poisoning
    /// is read from the flag or from that recovery.
    fn poison<T: Send>(mutex: &Mutex<T>) {
        crate::lock_recovery::forget_recoveries(mutex);
        std::thread::scope(|scope| {
            let holder = scope.spawn(|| {
                let _held = mutex.lock();
                panic!("a holder of the lock panics");
            });
            assert!(holder.join().is_err(), "the holder panicked");
        });
        assert!(
            mutex.is_poisoned() || crate::lock_recovery::was_recovered(mutex),
            "the panic poisoned the lock"
        );
    }

    /// A scratch directory under the system temp dir, removed when dropped,
    /// even on a failed assert.
    struct ScratchDir(std::path::PathBuf);

    impl ScratchDir {
        fn new(name: &str) -> Self {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.subsec_nanos());
            let dir = std::env::temp_dir()
                .join(format!("omnifrons-{name}-{}-{nanos}", std::process::id()));
            std::fs::create_dir(&dir).expect("the scratch directory must be created");
            Self(dir)
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Poison every table the supervisor locks.
    fn poison_every_table(supervisor: &TokioProcessSupervisor) {
        let inner = &supervisor.inner;
        poison(&inner.children);
        poison(&inner.terminal_order);
        poison(&inner.stopping);
        poison(&inner.sweeping);
        poison(&inner.settling);
        poison(&inner.lingering);
        poison(&inner.exit_members);
        poison(&inner.outputs);
        poison(&inner.terminals);
    }

    /// The last `State` frame `frames` yields before its channel closes.
    fn last_state(frames: &Receiver<OutputFrame>) -> Option<ProcessTerminalState> {
        let mut last = None;
        while let Ok(frame) = frames.recv_timeout(Duration::from_secs(10)) {
            if let FramePayload::State(state) = frame.payload {
                last = Some(state);
            }
        }
        last
    }

    /// Spawn a child that runs until stopped, let `poison_tables` poison
    /// some of the supervisor's locks, then observe it, stop it, observe
    /// and stop it again: every call answers as it would with no poisoned
    /// lock, and the run ends with the stopped state.
    fn observe_and_stop_after(poison_tables: impl FnOnce(&TokioProcessSupervisor)) {
        let mut supervisor = TokioProcessSupervisor::new();
        let spec = ProcessSpec::new("/bin/sh").with_args(["-c", "exec sleep 30"]);
        let id = supervisor.spawn(spec).expect("spawning sh must succeed");
        let frames = supervisor.subscribe(id).expect("subscribe must succeed");

        poison_tables(&supervisor);

        assert_eq!(supervisor.observe(id), Some(ProcessStatus::Running));
        let stopped = supervisor
            .stop(id, DEADLINE)
            .expect("a running child can still be stopped");
        assert!(
            matches!(
                stopped,
                ProcessTerminalState::Killed | ProcessTerminalState::Exited { .. }
            ),
            "stopped as {stopped:?}"
        );
        assert_eq!(
            supervisor.observe(id),
            Some(ProcessStatus::Terminal(stopped))
        );
        assert_eq!(
            supervisor.stop(id, DEADLINE),
            Ok(stopped),
            "a second stop answers the recorded state"
        );
        assert_eq!(last_state(&frames), Some(stopped), "the run ends");
    }

    #[test]
    fn a_child_is_observed_and_stopped_after_a_panic_poisoned_the_children_table() {
        observe_and_stop_after(|supervisor| {
            poison(&supervisor.inner.children);
            poison(&supervisor.inner.terminal_order);
        });
    }

    #[test]
    fn a_child_is_observed_and_stopped_after_a_panic_poisoned_the_settling_set() {
        observe_and_stop_after(|supervisor| poison(&supervisor.inner.settling));
    }

    #[test]
    fn a_child_is_observed_and_stopped_after_a_panic_poisoned_the_stopping_set() {
        observe_and_stop_after(|supervisor| poison(&supervisor.inner.stopping));
    }

    #[test]
    fn a_child_is_observed_and_stopped_after_a_panic_poisoned_the_group_records() {
        observe_and_stop_after(|supervisor| {
            poison(&supervisor.inner.lingering);
            poison(&supervisor.inner.exit_members);
        });
    }

    #[test]
    fn a_child_is_observed_and_stopped_after_a_panic_poisoned_the_output_table() {
        observe_and_stop_after(|supervisor| poison(&supervisor.inner.outputs));
    }

    /// A child that exits by itself after a panic poisoned the child table
    /// is still reaped by the self-exit reaper: its run ends with its exit
    /// state, with nobody calling `observe`. The child exits only once the
    /// table is poisoned (it waits for a file written after), and until
    /// `observe` only the reaper takes the table, so the reaper always
    /// meets it poisoned.
    #[test]
    fn a_child_that_exits_by_itself_after_the_children_table_was_poisoned_ends_its_run() {
        let scratch = ScratchDir::new("poisoned-self-exit");
        let go = scratch.0.join("go");
        let mut supervisor = TokioProcessSupervisor::new();
        let spec = ProcessSpec::new("/bin/sh").with_args([
            "-c".to_owned(),
            "while [ ! -e \"$1\" ]; do sleep 0.01; done; exit 3".to_owned(),
            "sh".to_owned(),
            go.to_str().expect("UTF-8 path").to_owned(),
        ]);
        let id = supervisor.spawn(spec).expect("spawning sh must succeed");
        let frames = supervisor.subscribe(id).expect("subscribe must succeed");

        poison(&supervisor.inner.children);
        std::fs::write(&go, b"").expect("the go file must be written");

        let exited = ProcessTerminalState::Exited { code: Some(3) };
        assert_eq!(last_state(&frames), Some(exited), "the run ends");
        assert!(
            crate::lock_recovery::was_recovered(&supervisor.inner.children),
            "the reaper took the poisoned table over"
        );
        assert_eq!(
            supervisor.observe(id),
            Some(ProcessStatus::Terminal(exited))
        );
    }

    /// With every table poisoned before it, a new child is still spawned,
    /// observed and stopped.
    #[test]
    fn a_child_spawned_after_every_table_was_poisoned_is_observed_and_stopped() {
        let mut supervisor = TokioProcessSupervisor::new();
        poison_every_table(&supervisor);

        let spec = ProcessSpec::new("/bin/sh").with_args(["-c", "exec sleep 30"]);
        let id = supervisor
            .spawn(spec)
            .expect("spawning sh must still succeed");
        let frames = supervisor.subscribe(id).expect("subscribe must succeed");

        assert_eq!(supervisor.observe(id), Some(ProcessStatus::Running));
        let stopped = supervisor
            .stop(id, DEADLINE)
            .expect("a running child can still be stopped");
        assert_eq!(
            supervisor.observe(id),
            Some(ProcessStatus::Terminal(stopped))
        );
        assert_eq!(last_state(&frames), Some(stopped), "the run ends");
    }
}

/// The Windows paths a host cannot make happen on demand, driven through
/// their seams: a child that exited before it could be assigned to a job.
#[cfg(all(test, windows))]
mod windows_seam_tests {
    use std::os::windows::process::ExitStatusExt as _;
    use std::time::{Duration, Instant};

    use omnifrons_app::{ProcessId, ProcessTerminalState};

    use super::windows::{Containment, contain};
    use super::{job::Job, reaped_state};

    /// A child that has already exited is not refused: it is tracked with an
    /// unproven job, which settles `OrphanRiskUncertain` even though the
    /// job is empty.
    #[test]
    fn a_child_that_exited_before_assignment_is_tracked_as_uncertain() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime must build");
        let _guard = runtime.enter();
        let mut child = tokio::process::Command::new("cmd")
            .args(["/C", "exit 3"])
            .spawn()
            .expect("cmd must spawn");
        let began = Instant::now();
        while child.try_wait().expect("try_wait must answer").is_none() {
            assert!(
                began.elapsed() < Duration::from_secs(30),
                "cmd never exited"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        let job = Job::new().expect("a job must be created");
        let containment = contain(&mut child, &job).expect("an exited child is not refused");

        assert_eq!(containment, Containment::ExitedFirst);
        assert!(job.is_unproven());
        assert_eq!(job.active_processes().expect("the job answers"), 0);
        let state = reaped_state(
            ProcessId(child.id().unwrap_or(0)),
            std::process::ExitStatus::from_raw(3),
            &job,
        );
        assert_eq!(state, ProcessTerminalState::OrphanRiskUncertain);
    }

    /// An empty, proven job settles as the exit it was.
    #[test]
    fn an_empty_proven_job_settles_as_the_exit() {
        let job = Job::new().expect("a job must be created");
        let state = reaped_state(ProcessId(1), std::process::ExitStatus::from_raw(3), &job);
        assert_eq!(state, ProcessTerminalState::Exited { code: Some(3) });
    }
}

#[cfg(test)]
mod program_log_name_tests {
    use super::program_log_name;

    /// S6: a path is logged as its file name only.
    #[test]
    fn a_path_is_logged_as_its_file_name() {
        assert_eq!(
            program_log_name("/home/someone/.local/bin/claude"),
            "claude"
        );
        assert_eq!(program_log_name("bin/claude"), "claude");
    }

    /// S6: a bare program name is logged as it is.
    #[test]
    fn a_bare_program_name_is_logged_as_it_is() {
        assert_eq!(program_log_name("claude"), "claude");
    }

    /// S6: on Windows either separator ends the directory part.
    #[cfg(windows)]
    #[test]
    fn a_windows_path_is_logged_as_its_file_name() {
        assert_eq!(
            program_log_name(r"C:\Users\someone\AppData\Local\claude.exe"),
            "claude.exe"
        );
        assert_eq!(program_log_name("C:/tools/claude.exe"), "claude.exe");
    }
}

/// #347: a stop that escalated to `SIGKILL` after its deadline reports
/// `Killed` -- its return value, the recorded state and the one `State`
/// frame -- whoever reaps the child, and a child that was not killed by a
/// stop keeps the state its reap shows.
#[cfg(all(test, unix))]
mod stop_killed_tests {
    use std::time::{Duration, Instant};

    use omnifrons_app::{
        FramePayload, OutputFrame, ProcessId, ProcessOutput, ProcessSpec, ProcessStatus,
        ProcessSupervisor, ProcessTerminalState,
    };

    use super::{ReapPacing, TokioProcessSupervisor};

    /// A reaper that polls once and then never again, whose claim `observe`
    /// stops honouring after 100 ms: an `observe` then reaps for itself.
    const STALLED: ReapPacing = ReapPacing {
        fast_poll: Duration::from_secs(3600),
        fast_window: Duration::from_secs(3600),
        slow_poll: Duration::from_secs(3600),
        slow_window: Duration::from_secs(7200),
        idle_poll: Duration::from_secs(3600),
        census_refresh: Duration::from_secs(3600),
        census_idle_refresh: Duration::from_secs(3600),
        census_bound: super::CENSUS_SIGHTINGS_BOUND,
        exit_grace: Duration::from_secs(2),
        stall_grace: Duration::from_millis(100),
        settle_wait: Duration::from_secs(5),
        in_flight_wait: super::IN_FLIGHT_REFRESH_WAIT,
    };

    /// Prints `ready` once SIGTERM is ignored, then idles in short sleeps
    /// (every one of them ignores SIGTERM too).
    const IGNORES_SIGTERM: &str = "trap '' TERM; echo ready; while :; do sleep 0.05; done";

    /// Kills the child's process group when dropped, so a failed assertion
    /// leaves nothing running.
    struct KillGroupOnDrop(u32);

    impl Drop for KillGroupOnDrop {
        fn drop(&mut self) {
            if let Ok(pid) = i32::try_from(self.0) {
                let _ = nix::sys::signal::killpg(
                    nix::unistd::Pid::from_raw(pid),
                    nix::sys::signal::Signal::SIGKILL,
                );
            }
        }
    }

    /// Pauses the first `stop` of `pid` right after its `SIGKILL`
    /// ([`super::GATED_KILLS`]) until opened or dropped.
    struct GatedKill(u32);

    impl GatedKill {
        fn new(pid: u32) -> Self {
            super::HELD_KILLS
                .lock()
                .expect("held kills poisoned")
                .retain(|held| *held != pid);
            super::GATED_KILLS
                .lock()
                .expect("gated kills poisoned")
                .push(pid);
            Self(pid)
        }

        /// Wait, at most 10 s, until a stop is paused at the gate.
        fn wait_until_reached(&self) {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !super::HELD_KILLS
                .lock()
                .expect("held kills poisoned")
                .contains(&self.0)
            {
                assert!(Instant::now() < deadline, "the stop must reach the gate");
                std::thread::sleep(Duration::from_millis(1));
            }
        }

        fn open(&self) {
            super::HELD_KILLS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .retain(|held| *held != self.0);
        }
    }

    impl Drop for GatedKill {
        fn drop(&mut self) {
            self.open();
            super::GATED_KILLS
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .retain(|armed| *armed != self.0);
        }
    }

    fn spawn_sh(
        supervisor: &mut TokioProcessSupervisor,
        script: &str,
    ) -> (
        ProcessId,
        std::sync::mpsc::Receiver<OutputFrame>,
        KillGroupOnDrop,
    ) {
        let id = supervisor
            .spawn(ProcessSpec::new("/bin/sh").with_args(["-c", script]))
            .expect("spawning sh must succeed");
        let group = KillGroupOnDrop(id.0);
        let frames = supervisor.subscribe(id).expect("subscribe must succeed");
        (id, frames, group)
    }

    /// Block until the child printed `ready`, its SIGTERM disposition set.
    fn wait_for_ready(frames: &std::sync::mpsc::Receiver<OutputFrame>) {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let left = end.saturating_duration_since(Instant::now());
            match frames.recv_timeout(left) {
                Ok(OutputFrame {
                    payload: FramePayload::Text { text, .. },
                    ..
                }) if text == "ready" => return,
                Ok(_) => {}
                Err(error) => panic!("no ready frame: {error}"),
            }
        }
    }

    /// Every `State` frame the receiver yields until its channel closes.
    fn drain_states(frames: &std::sync::mpsc::Receiver<OutputFrame>) -> Vec<ProcessTerminalState> {
        let mut states = Vec::new();
        while let Ok(frame) = frames.recv_timeout(Duration::from_secs(5)) {
            if let FramePayload::State(state) = frame.payload {
                states.push(state);
            }
        }
        states
    }

    /// `observe` until the child is terminal, at most 10 s.
    fn observe_until_terminal(
        supervisor: &TokioProcessSupervisor,
        id: ProcessId,
    ) -> ProcessTerminalState {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            match supervisor.observe(id) {
                Some(ProcessStatus::Terminal(state)) => return state,
                other => assert!(Instant::now() < end, "never terminal: {other:?}"),
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// The reaper stalls, so an `observe` reaps the `SIGKILLed` child before
    /// the stop's own poll does: it records `Killed`, and so do the stop,
    /// the entry and the one `State` frame. Before, `observe` recorded the
    /// bare signal exit and the stop returned it.
    #[test]
    fn an_observe_that_reaps_the_killed_child_first_records_killed() {
        let mut supervisor = TokioProcessSupervisor::build_with(None, STALLED);
        let (id, frames, _group) = spawn_sh(&mut supervisor, IGNORES_SIGTERM);
        wait_for_ready(&frames);
        let gate = GatedKill::new(id.0);

        let mut killer = supervisor.clone();
        let stop = std::thread::spawn(move || killer.stop(id, Duration::from_millis(200)));
        gate.wait_until_reached();

        // The stop has sent SIGKILL and is paused before its own poll.
        let observed = observe_until_terminal(&supervisor, id);
        assert_eq!(
            observed,
            ProcessTerminalState::Killed,
            "the observe that reaped the killed child"
        );

        gate.open();
        let stopped = stop
            .join()
            .expect("the stop must not panic")
            .expect("stop must return a result");
        assert_eq!(stopped, ProcessTerminalState::Killed, "the stop's report");
        assert_eq!(
            supervisor.observe(id),
            Some(ProcessStatus::Terminal(ProcessTerminalState::Killed)),
            "the recorded state"
        );
        assert_eq!(
            drain_states(&frames),
            vec![ProcessTerminalState::Killed],
            "exactly one State frame"
        );
    }

    /// A second stop, still inside its graceful budget, reaps the child the
    /// first stop `SIGKILL`ed: its graceful poll must not record the bare
    /// signal exit either.
    #[test]
    fn a_concurrent_stops_graceful_poll_that_reaps_the_killed_child_records_killed() {
        let mut supervisor = TokioProcessSupervisor::new();
        let stopping = std::sync::Arc::clone(&supervisor.inner.stopping);
        let (id, frames, _group) = spawn_sh(&mut supervisor, IGNORES_SIGTERM);
        wait_for_ready(&frames);
        let gate = GatedKill::new(id.0);

        let mut first = supervisor.clone();
        let first = std::thread::spawn(move || first.stop(id, Duration::from_millis(500)));
        let end = Instant::now() + Duration::from_secs(10);
        while !stopping.lock().expect("stopping poisoned").contains(&id) {
            assert!(Instant::now() < end, "the first stop must register");
            std::thread::sleep(Duration::from_millis(1));
        }
        let mut second = supervisor.clone();
        let second = std::thread::spawn(move || second.stop(id, Duration::from_secs(20)));

        // The first stop kills at its deadline and pauses; the second, still
        // polling for a graceful end, reaps the dead child meanwhile.
        gate.wait_until_reached();
        let end = Instant::now() + Duration::from_secs(10);
        while !second.is_finished() {
            assert!(Instant::now() < end, "the second stop must reap the child");
            std::thread::sleep(Duration::from_millis(2));
        }
        let second = second
            .join()
            .expect("the second stop must not panic")
            .expect("the second stop must return a result");
        assert_eq!(second, ProcessTerminalState::Killed, "the reaping stop");

        gate.open();
        let first = first
            .join()
            .expect("the first stop must not panic")
            .expect("the first stop must return a result");
        assert_eq!(first, ProcessTerminalState::Killed, "the killing stop");
        assert_eq!(
            supervisor.observe(id),
            Some(ProcessStatus::Terminal(ProcessTerminalState::Killed)),
            "the recorded state"
        );
        assert_eq!(
            drain_states(&frames),
            vec![ProcessTerminalState::Killed],
            "exactly one State frame"
        );
    }

    /// `reaped_or_killed` (the reap-state rule the self-exit reaper and
    /// `observe` share): the override applies to a death by `SIGKILL` only.
    #[test]
    fn reaped_or_killed_overrides_only_a_sigkill_death() {
        let run = |script: &str| {
            std::process::Command::new("/bin/sh")
                .args(["-c", script])
                .status()
                .expect("running sh")
        };
        let id = ProcessId(1);
        let sigkill = run("kill -9 $$");
        assert_eq!(sigkill.code(), None, "a signal exit has no code");
        assert_eq!(
            super::reaped_or_killed(id, sigkill, &(), true),
            ProcessTerminalState::Killed
        );
        assert_eq!(
            super::reaped_or_killed(id, sigkill, &(), false),
            ProcessTerminalState::Exited { code: None },
            "without a kill, the bare signal exit stands"
        );
        assert_eq!(
            super::reaped_or_killed(id, run("exit 5"), &(), true),
            ProcessTerminalState::Exited { code: Some(5) },
            "a numeric code proves SIGKILL did not end it"
        );
        assert_eq!(
            super::reaped_or_killed(id, run("kill -15 $$"), &(), true),
            ProcessTerminalState::Exited { code: None },
            "another signal is not the kill either"
        );
    }

    fn recorded_of(
        supervisor: &TokioProcessSupervisor,
        id: ProcessId,
    ) -> std::sync::Arc<super::Recorded> {
        match supervisor
            .inner
            .children
            .lock()
            .expect("children poisoned")
            .get(&id)
        {
            Some(super::Tracked::Running(_, _, kept, ..)) => std::sync::Arc::clone(kept),
            _ => panic!("the child must be running"),
        }
    }

    /// A child that exits by itself with a real code while the stop's mark
    /// is set (it was a zombie when the stop marked) keeps that code when an
    /// `observe` reaps it.
    #[test]
    fn a_child_that_exited_with_a_code_under_a_kill_mark_keeps_its_code() {
        let mut supervisor = TokioProcessSupervisor::build_with(None, STALLED);
        let script = "exec 1>&- 2>&-; sleep 0.3; exit 5";
        let (id, frames, _group) = spawn_sh(&mut supervisor, script);
        recorded_of(&supervisor, id).set_kill_sent();

        assert_eq!(
            observe_until_terminal(&supervisor, id),
            ProcessTerminalState::Exited { code: Some(5) }
        );
        assert_eq!(
            drain_states(&frames),
            vec![ProcessTerminalState::Exited { code: Some(5) }]
        );
    }

    /// A stop whose own `SIGKILL` fails withdraws only its own mark: another
    /// stop's delivered kill stays marked, so a reap after it is `Killed`.
    #[test]
    fn a_stop_whose_sigkill_failed_does_not_erase_another_stops_kill() {
        let mut supervisor = TokioProcessSupervisor::build_with(None, STALLED);
        let (id, frames, _group) = spawn_sh(&mut supervisor, IGNORES_SIGTERM);
        wait_for_ready(&frames);
        let gate = GatedKill::new(id.0);

        let mut killer = supervisor.clone();
        let first = std::thread::spawn(move || killer.stop(id, Duration::from_millis(200)));
        gate.wait_until_reached();

        // The first stop delivered `SIGKILL`. A second stop's `SIGKILL`
        // fails (`EPERM`, nothing sent) and it gives up its own mark.
        let _failing = super::register_hook(&super::FAILING_KILLS, id.0);
        let kept = recorded_of(&supervisor, id);
        let pgid = nix::unistd::Pid::from_raw(i32::try_from(id.0).expect("pid fits in i32"));
        assert!(matches!(
            super::unix::send_sigkill(Some(&kept), pgid, id),
            super::unix::SignalOutcome::Uncertain(_)
        ));

        assert_eq!(
            observe_until_terminal(&supervisor, id),
            ProcessTerminalState::Killed,
            "the reap after the first stop's kill"
        );
        gate.open();
        assert_eq!(
            first
                .join()
                .expect("the stop must not panic")
                .expect("stop must return a result"),
            ProcessTerminalState::Killed
        );
        assert_eq!(
            drain_states(&frames),
            vec![ProcessTerminalState::Killed],
            "exactly one State frame"
        );
    }

    /// Unchanged: a child that ends on the stop's SIGTERM within the
    /// deadline is `Exited`, with its code when the OS reports one.
    #[test]
    fn a_child_that_ends_on_sigterm_within_the_deadline_still_reports_exited() {
        let mut supervisor = TokioProcessSupervisor::new();
        let script = "trap 'exit 3' TERM; echo ready; while :; do sleep 0.05; done";
        let (id, frames, _group) = spawn_sh(&mut supervisor, script);
        wait_for_ready(&frames);

        let stopped = supervisor
            .stop(id, Duration::from_secs(10))
            .expect("stop must return a result");
        assert_eq!(stopped, ProcessTerminalState::Exited { code: Some(3) });
        assert_eq!(
            supervisor.observe(id),
            Some(ProcessStatus::Terminal(ProcessTerminalState::Exited {
                code: Some(3)
            }))
        );
        assert_eq!(
            drain_states(&frames),
            vec![ProcessTerminalState::Exited { code: Some(3) }]
        );
    }

    /// Unchanged: a child killed from outside with no stop in progress keeps
    /// the bare signal exit its reap shows.
    #[test]
    fn a_self_exit_with_no_stop_is_unchanged() {
        let mut supervisor = TokioProcessSupervisor::new();
        let (id, frames, _group) = spawn_sh(&mut supervisor, IGNORES_SIGTERM);
        wait_for_ready(&frames);

        let pid = nix::unistd::Pid::from_raw(i32::try_from(id.0).expect("pid fits in i32"));
        nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGKILL).expect("kill the child");
        assert_eq!(
            observe_until_terminal(&supervisor, id),
            ProcessTerminalState::Exited { code: None }
        );
        assert_eq!(
            drain_states(&frames),
            vec![ProcessTerminalState::Exited { code: None }]
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod shutdown_registration_tests {
    //! A spawn held between its fork and its registration while a shutdown
    //! runs: its child never outlives the spawn, in time or late.

    use super::TokioProcessSupervisor;
    use omnifrons_app::{ProcessSpec, ProcessSupervisor as _, SupervisorError};
    use std::sync::mpsc;
    use std::time::Duration;

    /// Whether `pid` runs (a zombie does not).
    fn runs(pid: u32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|stat| {
                stat.rsplit_once(')')
                    .map(|(_, rest)| rest.trim_start().to_string())
            })
            .and_then(|rest| rest.chars().next())
            .is_some_and(|state| state != 'Z' && state != 'X')
    }

    /// Starts a spawn that stops between fork and registration; returns
    /// the child's pid, the go, and the spawn's answer.
    fn held_spawn(
        supervisor: &TokioProcessSupervisor,
    ) -> (
        u32,
        mpsc::Sender<()>,
        std::thread::JoinHandle<Result<omnifrons_app::ProcessId, SupervisorError>>,
    ) {
        let (reached_tx, reached) = mpsc::channel();
        let (resume, resume_rx) = mpsc::channel();
        *supervisor.inner.hold_registration.lock().expect("hold") = Some((reached_tx, resume_rx));
        let mut spawner = supervisor.clone();
        let spawn =
            std::thread::spawn(move || spawner.spawn(ProcessSpec::new("sleep").with_args(["30"])));
        let pid = reached
            .recv_timeout(Duration::from_secs(10))
            .expect("the spawn forked");
        assert!(runs(pid), "the held child runs");
        (pid, resume, spawn)
    }

    /// The verifier's case: a spawn admitted before the shutdown and held
    /// before its fork (as by another fork holding the spawn lock) until the
    /// shutdown has returned never forks.
    #[test]
    fn a_delayed_fork_cannot_start_after_shutdown() {
        let supervisor = TokioProcessSupervisor::new();
        let (reached_tx, reached) = mpsc::channel();
        let (resume, resume_rx) = mpsc::channel();
        *supervisor.inner.hold_fork.lock().expect("hold") = Some((reached_tx, resume_rx));
        let mut spawner = supervisor.clone();
        let spawn =
            std::thread::spawn(move || spawner.spawn(ProcessSpec::new("sleep").with_args(["30"])));
        reached
            .recv_timeout(Duration::from_secs(10))
            .expect("admitted");
        supervisor.shutdown();
        resume.send(()).expect("resume");
        let answer = spawn.join().expect("spawn");
        assert!(
            matches!(answer, Err(SupervisorError::Spawn(_))),
            "{answer:?}"
        );
        assert!(
            supervisor.inner.outputs.lock().expect("outputs").is_empty(),
            "nothing was forked"
        );
    }

    /// Forked before the shutdown began and registered while it waits: the
    /// child is gone when the shutdown returns, and the spawn is refused.
    #[test]
    fn a_spawn_registering_during_the_shutdown_ends_its_child() {
        let supervisor = TokioProcessSupervisor::new();
        let (pid, resume, spawn) = held_spawn(&supervisor);
        let shutting = supervisor.clone();
        let shutdown = std::thread::spawn(move || shutting.shutdown());
        std::thread::sleep(Duration::from_millis(200));
        resume.send(()).expect("resume");
        shutdown.join().expect("shutdown");
        assert!(!runs(pid), "child {pid} outlived the shutdown");
        assert!(matches!(
            spawn.join().expect("spawn"),
            Err(SupervisorError::Spawn(_))
        ));
    }

    /// Registered after the shutdown returned past its wait, the remainder
    /// the docs name (an exec stuck past the bound): the spawn ends its own
    /// child and is refused, provided the process still runs.
    #[test]
    fn a_spawn_registering_after_the_shutdown_ends_its_child() {
        let mut supervisor = TokioProcessSupervisor::new();
        std::sync::Arc::get_mut(&mut supervisor.inner)
            .expect("the only handle")
            .shutdown_fork_wait = Duration::from_millis(300);
        let (pid, resume, spawn) = held_spawn(&supervisor);
        supervisor.shutdown();
        assert!(
            runs(pid),
            "still held: forked, not registered, when the shutdown returns"
        );
        resume.send(()).expect("resume");
        let answer = spawn.join().expect("spawn");
        assert!(
            matches!(answer, Err(SupervisorError::Spawn(_))),
            "{answer:?}"
        );
        assert!(!runs(pid), "child {pid} outlived its refused spawn");
        supervisor.shutdown();
    }

    /// A new run that takes a pid an earlier run of this supervisor had
    /// starts with nothing of it: not asked to stop, and none of the group
    /// members its exit read or its verdict kept, so a shutdown never ends
    /// what an earlier run left by treating it as this one's (L121).
    #[test]
    fn a_new_run_on_a_reused_pid_inherits_nothing_the_shutdown_reads() {
        let supervisor = TokioProcessSupervisor::new();
        let (pid, resume, spawn) = held_spawn(&supervisor);
        let id = omnifrons_app::ProcessId(pid);
        let stale = Vec::new();
        supervisor
            .inner
            .asked_to_stop
            .lock()
            .expect("asked")
            .insert(id);
        supervisor
            .inner
            .exit_members
            .lock()
            .expect("exit")
            .insert(id, stale.clone());
        supervisor
            .inner
            .lingering
            .lock()
            .expect("lingering")
            .insert(id, stale);
        resume.send(()).expect("resume");
        let id = spawn.join().expect("spawn").expect("started");
        let inherited = (
            supervisor
                .inner
                .asked_to_stop
                .lock()
                .expect("asked")
                .contains(&id),
            supervisor
                .inner
                .exit_members
                .lock()
                .expect("exit")
                .contains_key(&id),
            supervisor
                .inner
                .lingering
                .lock()
                .expect("lingering")
                .contains_key(&id),
        );
        supervisor.shutdown();
        assert_eq!(inherited, (false, false, false));
    }
}

/// What the shutdown reads of each run (S18, L121), over its tables.
#[cfg(all(test, target_os = "linux"))]
mod shutdown_reach_tests {
    use super::descendants::{self, Census, Identity};
    use super::{RecordedCensus, TokioProcessSupervisor, Tracked};
    use omnifrons_app::{ProcessId, ProcessTerminalState};
    use std::time::{Duration, Instant};

    /// A `sleep 60` of this test's own, with its identity.
    fn sleeper() -> (std::process::Child, Identity) {
        let child = std::process::Command::new("sleep")
            .arg("60")
            .spawn()
            .expect("sleep");
        let pid = nix::unistd::Pid::from_raw(i32::try_from(child.id()).expect("pid"));
        (child, descendants::identity_of(pid))
    }

    /// Whether `child` is still running after at most 2 s.
    fn still_runs(child: &mut std::process::Child) -> bool {
        let begun = Instant::now();
        while begun.elapsed() < Duration::from_secs(2) {
            if child.try_wait().expect("try_wait").is_some() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }

    /// Records, for the run `id`, one process in each table the shutdown
    /// may read: what its census walks proved, the census of a stop in
    /// flight, the group members read at its exit, and those its verdict
    /// kept lingering.
    fn record(supervisor: &TokioProcessSupervisor, id: ProcessId, proved: &[Identity; 4]) {
        let inner = &supervisor.inner;
        inner.children.lock().expect("children").insert(
            id,
            Tracked::Terminal(ProcessTerminalState::Exited { code: Some(0) }),
        );
        let census = RecordedCensus::default();
        census
            .known
            .lock()
            .expect("known")
            .add(&Census::Snapshot(vec![proved[0]]), 4096);
        inner
            .child_censuses
            .lock()
            .expect("censuses")
            .insert(id, census);
        inner
            .censuses
            .lock()
            .expect("stops")
            .insert(id, vec![(0, Census::Snapshot(vec![proved[1]]), false)]);
        inner
            .exit_members
            .lock()
            .expect("exit")
            .insert(id, vec![proved[2]]);
        inner
            .lingering
            .lock()
            .expect("lingering")
            .insert(id, vec![proved[3]]);
    }

    /// The shutdown ends, by identity, everything the tables hold of a run
    /// asked to stop whose verdict is recorded, and touches none of it for
    /// a run that ended by itself with its verdict.
    #[test]
    fn the_shutdown_ends_all_proved_of_a_run_asked_to_stop_and_nothing_of_a_self_ended_one() {
        let supervisor = TokioProcessSupervisor::new();
        let (asked, ended) = (ProcessId(u32::MAX - 1), ProcessId(u32::MAX - 2));
        let mut asked_procs: Vec<_> = (0..4).map(|_| sleeper()).collect();
        let mut ended_procs: Vec<_> = (0..4).map(|_| sleeper()).collect();
        let ids = |procs: &[(std::process::Child, Identity)]| {
            [procs[0].1, procs[1].1, procs[2].1, procs[3].1]
        };
        record(&supervisor, asked, &ids(&asked_procs));
        record(&supervisor, ended, &ids(&ended_procs));
        supervisor
            .inner
            .asked_to_stop
            .lock()
            .expect("asked")
            .insert(asked);
        supervisor.shutdown();
        let asked_left: Vec<bool> = asked_procs.iter_mut().map(|(c, _)| still_runs(c)).collect();
        let ended_left: Vec<bool> = ended_procs
            .iter_mut()
            .map(|(c, _)| c.try_wait().expect("try_wait").is_none())
            .collect();
        for (child, _) in asked_procs.iter_mut().chain(ended_procs.iter_mut()) {
            let _ = child.kill();
            let _ = child.wait();
        }
        assert_eq!(
            asked_left, [false; 4],
            "asked to stop: which outlived the shutdown"
        );
        assert_eq!(
            ended_left, [true; 4],
            "ended by itself: which the shutdown ended"
        );
    }
}

/// The shutdown's one decision per run (S18, L121), pure.
#[cfg(all(test, target_os = "linux"))]
mod shutdown_class_tests {
    use super::{ShutdownClass, shutdown_class};
    use std::time::Duration;

    const WAIT: Duration = Duration::from_secs(5);

    /// An entry still `Running` (its leader alive, or ended and not yet
    /// reaped) is running, asked to stop or not.
    #[test]
    fn an_unreaped_run_is_running() {
        assert_eq!(
            shutdown_class(true, None, false, false, WAIT),
            ShutdownClass::Running
        );
        assert_eq!(
            shutdown_class(true, None, false, true, WAIT),
            ShutdownClass::AskedToStop
        );
    }

    /// A reaped run whose verdict is owed is running while `observe` says
    /// so: within the settle wait, or while a stop sweeps it; past the
    /// wait `observe` reports the reap and it has ended by itself.
    #[test]
    fn a_reaped_run_is_running_only_while_observe_says_so() {
        let just = Some(Duration::from_millis(1));
        assert_eq!(
            shutdown_class(false, just, false, false, WAIT),
            ShutdownClass::Running
        );
        assert_eq!(
            shutdown_class(false, None, true, false, WAIT),
            ShutdownClass::Running
        );
        assert_eq!(
            shutdown_class(false, Some(WAIT), false, false, WAIT),
            ShutdownClass::EndedByItself
        );
    }

    /// A run with its verdict is asked to stop if a stop was asked while
    /// it ran, and otherwise ended by itself, whatever the verdict.
    #[test]
    fn a_run_with_its_verdict_is_asked_to_stop_or_ended_by_itself() {
        assert_eq!(
            shutdown_class(false, None, false, true, WAIT),
            ShutdownClass::AskedToStop
        );
        assert_eq!(
            shutdown_class(false, None, false, false, WAIT),
            ShutdownClass::EndedByItself
        );
    }
}
