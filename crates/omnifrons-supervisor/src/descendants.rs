//! Proving that a stopped child left no descendant process behind (Linux).
//!
//! `stop` used to send `killpg(SIGTERM)` to the child's process group and
//! report `Exited` the moment the *direct child* was reaped, without ever
//! asking whether anything else was still running. VP-001 evidence row
//! `VP-001-VP-S6-02` (CI run 35450847942, pinned `ubuntu-24.04` baseline)
//! recorded what that costs: an agent spawned a descendant that called
//! `setsid`, so `killpg` never reached it, and the product reported
//! `exited (code unreported)` while that descendant was still alive with
//! its original `starttime`. `docs/target-architecture.md` § Required
//! failure states requires the opposite -- "Process descendants unproven
//! stopped -> Orphan-risk/uncertain".
//!
//! This module supplies the proof `stop` was missing:
//!
//! 1. **Census** ([`Census::take`]), taken while the child is still alive:
//!    walk `/proc` by parent chain and record every descendant as
//!    `(pid, starttime)`. A child that already exited and only awaits its
//!    reap has no descendant left to walk to, so Stop then folds in the
//!    census its self-exit reaper kept while it lived
//!    ([`Census::take_at_stop`], #199).
//! 2. **Verify and sweep** ([`Census::settle`]), after the child is
//!    reaped: re-read every recorded `(pid, starttime)`, terminate the
//!    ones still running (`SIGTERM`, bounded wait, `SIGKILL`), and check
//!    the process group itself for anything the census never saw.
//! 3. **Report honestly**: the caller's reap-derived state survives only
//!    when *every* recorded process is proven gone and the group is empty.
//!    Anything unproven -- including a recorded descendant still running --
//!    becomes [`ProcessTerminalState::OrphanRiskUncertain`].
//!
//! The sweep only reaches what the census recorded. Anything outside it --
//! a descendant born after the snapshot -- is reported by the group check
//! and never swept, because this module will not signal a pid it cannot
//! identify.
//!
//! # The census of a child that exits on its own
//!
//! A child that exits by itself is not being stopped, so nothing is swept
//! for it: [`Census::leftovers`] reports what is still running and leaves it
//! running (Stop stays the operator's way to end it). Its census cannot be
//! taken at the exit -- the child's descendants are reparented the moment
//! it exits, before it is even reaped, so a walk then finds none -- so the
//! self-exit reaper (`crate::SelfExitReaper`) walks while the child lives
//! and folds every walk into one census ([`Census::refresh`]: a union of
//! sightings, never a replacement, that forgets only the sightings no
//! longer alive, so its bound counts the descendants alive at once):
//!
//! - **Interval.** One walk at spawn, then one every 250 ms for the first
//!   minute, then one every 30 s for as long as the child lives; the 250 ms
//!   cadence restarts for a minute when the child's output closes. A full
//!   `/proc` walk reads every process's `stat`, which is what bounds how
//!   often it can run. Because a walk reads the whole host, one walk at a
//!   time serves the census refreshes of every child of a supervisor
//!   (`crate::SharedWalks`): a child's refresh folds only a walk that
//!   started at or after it was requested, as when each child walked for
//!   itself, and the next refresh is timed from that request, not from the
//!   start of the walk folded, so the window above is unchanged; refreshes
//!   that queue behind the walk in flight share the next one, so the cost
//!   grows with the children far less than the walks would (a refresh that
//!   overlaps no walk still takes its own). Measured with
//!   `tests/census_cost.rs` (#197; release build, about 1,400 host
//!   processes, one walk about 20 ms): 16 children in their first minute
//!   cost about 1.5 CPU cores when each walked for itself, and about 0.2
//!   (0.18 to 0.26 over two runs) with the shared walk, against about 0.08
//!   for a single child; never more than one refresh walk runs at a time
//!   while none is stuck (one still running after 1 s is taken for stuck,
//!   and refreshes walk on their own until it ends), though the census
//!   taken at a child's spawn and the one at its exit still walk on their
//!   own.
//! - **Blind spot.** A walk links a descendant to the child only through
//!   its parent chain, and that chain breaks the moment the child -- or any
//!   process between them -- exits. A descendant that calls `setsid` (or
//!   otherwise leaves the process group) and loses that link between two
//!   walks, before any walk saw it, is never seen: neither by the census
//!   nor by the group check. That covers one forked within the last
//!   interval before the child exits (at most 250 ms early on, 30 s later)
//!   and one double-forked through an intermediate that exits at once.
//!   `sh -c 'setsid sleep 3600 & exit 0'` is the shortest form: the child
//!   is gone within a millisecond of the fork, before any walk. A walk
//!   still in flight when the child exits is awaited and adopted before the
//!   reap, so what it saw counts.
//!
//! # What this still cannot prove
//!
//! This is **not** cgroup containment, and nothing here should be read as
//! a containment guarantee (`src-tauri/src/health.rs` still reports
//! containment as `unproven`, deliberately):
//!
//! - **The census is a snapshot.** Reading `/proc` is racy by nature: a
//!   descendant spawned *after* the snapshot and *before* the signal is not
//!   in the census. If it stays in the process group the group check below
//!   still catches it; if it also calls `setsid` it is invisible to both,
//!   and this stop reports a clean state it did not actually prove for that
//!   one process. Closing that window needs a kernel-side boundary (a
//!   cgroup, a PID namespace), not a better `/proc` walk.
//! - **`(pid, starttime)` is checked, then signalled.** The pid could in
//!   principle be recycled in the window between reading `/proc/<pid>/stat`
//!   and the `kill` that follows it. The check makes that window as small
//!   as a userspace implementation can; only a pidfd would remove it.
//! - **An entry we cannot read is not evidence.** A `/proc` that hides or
//!   refuses entries (`hidepid`, a restricted container) makes every stop
//!   report `orphan-risk/uncertain`, because the supervisor genuinely
//!   cannot see the process tree it is claiming things about.
//!
//! Linux only: this walks `/proc`, which the other unixes this workspace
//! builds for do not have. There, `stop` keeps its pre-existing behaviour
//! (`crate::unix::Census`) -- the same documented gap as before this
//! module existed, not a new one.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::time::{Duration, Instant};

use nix::errno::Errno;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;

use omnifrons_app::ProcessTerminalState;

/// Where the census reads from. Parameterized only so this module's own
/// tests can point the same code at a synthetic tree.
const PROC_ROOT: &str = "/proc";

/// `proc(5)`'s process state for a terminated-but-unreaped process. A
/// zombie runs no code and holds no resources: it is already terminated,
/// so it is never counted as a survivor and never signalled (which would
/// be a no-op regardless).
const ZOMBIE_STATE: char = 'Z';

/// How long recorded survivors are given to die after `SIGTERM`, and again
/// after `SIGKILL`. Bounded and fixed: `stop` already has the caller's own
/// deadline for the direct child, and this sweep must not turn into a
/// second, open-ended wait.
const SWEEP_GRACE: Duration = Duration::from_millis(300);

/// How often the sweep re-reads `/proc` while waiting out a grace period.
const SWEEP_POLL: Duration = Duration::from_millis(20);

/// One recorded process: its pid paired with the `starttime`
/// (`proc(5)` field 22) observed for it at census time.
///
/// The pair, never the pid alone: pids are recycled, and a recorded pid
/// whose `starttime` no longer matches is a *different* process: never a
/// survivor of the one that was recorded, and never something this module
/// will signal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Identity {
    pid: Pid,
    starttime: u64,
}

/// The four `/proc/<pid>/stat` fields this module reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stat {
    /// `proc(5)` field 3.
    state: char,
    /// `proc(5)` field 4.
    ppid: Pid,
    /// `proc(5)` field 5.
    pgrp: Pid,
    /// `proc(5)` field 22.
    starttime: u64,
}

/// One full read of the host's process table, as a census refresh folds it
/// in ([`Census::refresh`]): every process's `/proc/<pid>/stat`, or why
/// that could not be read. A walk reads every process on the host, so one
/// walk serves the census of every child of a supervisor (#197).
pub(crate) struct Walk(Result<HashMap<Pid, Stat>, Unproven>);

impl Walk {
    /// Read the whole process table now. Blocking: a procfs walk.
    pub(crate) fn take() -> Self {
        Self::take_in(Path::new(PROC_ROOT))
    }

    fn take_in(proc_root: &Path) -> Self {
        Self(read_table(proc_root))
    }
}

/// Why something about a stopped child's descendants could not be proven.
///
/// Every variant means the same thing to a caller -- report
/// [`ProcessTerminalState::OrphanRiskUncertain`], never a clean stop --
/// and differs only in what gets logged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unproven {
    /// `/proc` itself could not be listed, so no census exists at all.
    ProcUnreadable,
    /// A `/proc/<pid>` entry existed but could not be read or parsed: one
    /// live process could not be classified, and it may be a descendant.
    EntryUnreadable,
    /// The child had no `/proc` entry to walk down from, so its
    /// descendants (if any) could never be enumerated. Not an ordinary
    /// outcome: `stop` takes the census while still holding an unreaped
    /// `Child`, and even an exited-but-unreaped child is a zombie with a
    /// `/proc` entry of its own.
    ChildEntryMissing,
    /// A recorded descendant was still running after both sweep signals
    /// and both grace periods.
    DescendantStillRunning,
    /// Signalling a recorded survivor failed for a reason other than "that
    /// process is already gone", so whether it was terminated is unknown.
    SignalFailed(Errno),
    /// Something was still in the stopped child's process group once the
    /// census had been accounted for -- a descendant spawned after the
    /// snapshot, which is exactly the residual race this module cannot
    /// close.
    GroupNotEmpty,
    /// A recorded descendant was still running when the child that exited
    /// on its own was reaped ([`Census::leftovers`], which never sweeps).
    DescendantOutlivedChild,
    /// The census reached its sighting bound and stopped recording.
    TooManySightings,
    /// The blocking task that walks `/proc` for the census failed to run
    /// (it panicked, or the runtime is shutting down), so no census exists.
    CensusTaskFailed,
}

impl std::fmt::Display for Unproven {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ProcUnreadable => f.write_str("/proc could not be listed"),
            Self::EntryUnreadable => f.write_str("a /proc entry could not be read or parsed"),
            Self::ChildEntryMissing => f.write_str("the child had no /proc entry to census"),
            Self::DescendantStillRunning => f.write_str("a recorded descendant outlived the sweep"),
            Self::SignalFailed(errno) => {
                write!(f, "signalling a recorded descendant failed: {errno}")
            }
            Self::GroupNotEmpty => {
                f.write_str("the child's process group still held a process the census never saw")
            }
            Self::DescendantOutlivedChild => {
                f.write_str("a recorded descendant outlived the child that exited on its own")
            }
            Self::TooManySightings => f.write_str("the census reached its sighting bound"),
            Self::CensusTaskFailed => f.write_str("the census task failed to run"),
        }
    }
}

/// Shown for a descendant whose command name could no longer be read.
const UNKNOWN_COMM: &str = "?";

/// What a child that exited on its own left behind ([`Census::leftovers`]).
///
/// Nothing here was signalled: a self-exit is not a stop, so its
/// descendants are reported and left running, and Stop stays the operator's
/// way to end them. [`Census::settle`] is the stop-time counterpart, which
/// sweeps.
pub(crate) struct Leftovers {
    /// Why the reap-derived state cannot stand, if it cannot: a recorded
    /// descendant still running, a process still in the child's group, or a
    /// census that proves nothing.
    pub(crate) unproven: Option<Unproven>,
    /// Recorded descendants still running *outside* the child's process
    /// group, as `(pid, command name)`: the ones a group check cannot see.
    pub(crate) escaped: Vec<(Pid, String)>,
    /// The processes still running in the child's process group with the
    /// start time they were trusted with: what lets a later Stop prove the
    /// group is still the original one ([`member_still_in_group`]). Trusted
    /// are only descendants the census sighted while the child lived, and
    /// group members read while the exited child was still an unreaped
    /// zombie ([`exit_group_census`]: the zombie holds the pid that is also
    /// the group's id, so that id cannot have been reused yet). Never a
    /// process first seen after the reap: by then the group may have
    /// emptied and its id been recycled for an unrelated group, whose
    /// members would prove nothing.
    pub(crate) members: Vec<Identity>,
}

/// Every descendant of a child that a walk once proved, with the identity it
/// was proved with, kept apart from the census's verdict (L117): a failed
/// walk makes the verdict unproven ([`Census::merge`]) but never erases
/// these, and a later good walk drops only those it shows gone, zombie, or
/// replaced (the same pid with another start time), and adds what it sights.
/// Only the supervisor's shutdown reads them; no verdict, `stop` or
/// `observe` does.
///
/// Bounded like the census's sightings: once `bound` are known, a
/// descendant first proved later is not kept (the census is then unproven
/// already, [`Unproven::TooManySightings`]); every one already kept stays
/// until a good walk shows it gone.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Known(Vec<Identity>);

impl Known {
    /// The identities kept.
    pub(crate) fn identities(&self) -> &[Identity] {
        &self.0
    }

    /// Keep what `census` sighted, when it is a snapshot; an unavailable
    /// census adds nothing and erases nothing.
    pub(crate) fn add(&mut self, census: &Census, bound: usize) {
        for identity in census.identities() {
            self.keep(*identity, bound);
        }
    }

    /// Fold a walk of `child`'s descendants: a failed walk changes nothing;
    /// a good one drops what it shows gone, zombie or replaced, then keeps
    /// what it sights.
    pub(crate) fn fold(&mut self, walk: &Walk, child: Pid, bound: usize) {
        let Ok(table) = &walk.0 else {
            return;
        };
        self.0.retain(|identity| {
            table.get(&identity.pid).is_some_and(|stat| {
                stat.starttime == identity.starttime && stat.state != ZOMBIE_STATE
            })
        });
        for identity in descendants_of(table, child) {
            if table
                .get(&identity.pid)
                .is_some_and(|stat| stat.state != ZOMBIE_STATE)
            {
                self.keep(identity, bound);
            }
        }
    }

    fn keep(&mut self, identity: Identity, bound: usize) {
        if !self.0.contains(&identity) && self.0.len() < bound {
            self.0.push(identity);
        }
    }
}

/// What was recorded about a child's descendants before it was signalled.
#[derive(Clone)]
pub(crate) enum Census {
    /// A `(pid, starttime)` snapshot of every descendant observed while
    /// the child was still alive. Possibly empty -- which is a real
    /// observation ("it had none at that instant"), not a missing one.
    Snapshot(Vec<Identity>),
    /// No usable snapshot exists, for the recorded reason. Nothing about
    /// descendants can be proven, so no clean stop can be reported.
    Unavailable(Unproven),
}

impl Census {
    /// Record every descendant of `child` alive right now.
    ///
    /// Must be called while `child` is still alive (or at least unreaped):
    /// once a process is reaped its children have already been reparented
    /// away, and the chain that identifies them as *its* descendants is
    /// gone for good.
    pub(crate) fn take(child: Pid) -> Self {
        Self::take_in(Path::new(PROC_ROOT), child)
    }

    fn take_in(proc_root: &Path, child: Pid) -> Self {
        match read_table(proc_root) {
            Err(reason) => Self::Unavailable(reason),
            Ok(table) => Self::from_table(&table, child),
        }
    }

    /// [`Self::take`] for a Stop. A walk that finds `child` already exited
    /// (an unreaped zombie) links no descendant to it, since the kernel
    /// reparented them at the exit, so the census the self-exit reaper kept
    /// while the child lived, read through `recorded` only once this walk
    /// has found the exit, is folded into that walk ([`Self::refresh`]) and
    /// the Stop sweeps what it sighted (#199). A recorded census that proves
    /// nothing stays that way. While the child is alive, the Stop keeps the
    /// census of its own walk, as before, and `recorded` is not read.
    pub(crate) fn take_at_stop(
        child: Pid,
        recorded: impl FnOnce() -> Option<Self>,
        bound: usize,
    ) -> Self {
        Self::take_at_stop_in(Path::new(PROC_ROOT), child, recorded, bound)
    }

    fn take_at_stop_in(
        proc_root: &Path,
        child: Pid,
        recorded: impl FnOnce() -> Option<Self>,
        bound: usize,
    ) -> Self {
        let table = match read_table(proc_root) {
            Ok(table) => table,
            Err(reason) => return Self::Unavailable(reason),
        };
        let exited = table
            .get(&child)
            .is_some_and(|stat| stat.state == ZOMBIE_STATE);
        match exited.then(recorded).flatten() {
            Some(recorded) => recorded.refresh(&Walk(Ok(table)), child, bound),
            None => Self::from_table(&table, child),
        }
    }

    fn from_table(table: &HashMap<Pid, Stat>, child: Pid) -> Self {
        if table.contains_key(&child) {
            Self::Snapshot(descendants_of(table, child))
        } else {
            Self::Unavailable(Unproven::ChildEntryMissing)
        }
    }

    /// Fold a later walk into this census: first forget every recorded
    /// sighting that is no longer alive, judged by the same walk, then merge
    /// the walk's own sightings ([`Self::merge`]), keeping at most `bound`.
    ///
    /// Forgetting changes no verdict: a sighting that is gone, a zombie, or
    /// a pid now carrying another start time can never count as a
    /// leftover ([`Self::leftovers`]) or a survivor ([`Self::settle`]), and
    /// a process that ended never comes back. What it changes is what the
    /// bound counts: the descendants alive at the same time, not every one
    /// the child ever ran. A walk of the unreaped zombie child still erases
    /// nothing that is alive. One walk can be folded into the census of
    /// every child of a supervisor ([`Walk`]).
    pub(crate) fn refresh(self, walk: &Walk, child: Pid, bound: usize) -> Self {
        match &walk.0 {
            Err(reason) => self.merge(Self::Unavailable(*reason), bound),
            Ok(table) => self
                .without_the_dead(table)
                .merge(Self::from_table(table, child), bound),
        }
    }

    #[cfg(test)]
    fn refresh_in(self, proc_root: &Path, child: Pid, bound: usize) -> Self {
        self.refresh(&Walk::take_in(proc_root), child, bound)
    }

    /// This census without the sightings `table` shows are no longer alive.
    fn without_the_dead(self, table: &HashMap<Pid, Stat>) -> Self {
        match self {
            Self::Snapshot(mut seen) => {
                seen.retain(|identity| {
                    table.get(&identity.pid).is_some_and(|stat| {
                        stat.starttime == identity.starttime && stat.state != ZOMBIE_STATE
                    })
                });
                Self::Snapshot(seen)
            }
            unavailable @ Self::Unavailable(_) => unavailable,
        }
    }

    /// Merge a later walk into this census: the union of every
    /// `(pid, starttime)` either one sighted, never a replacement.
    ///
    /// A walk only adds what it saw. One taken once the child has exited
    /// (an unreaped zombie, whose descendants were reparented at its exit,
    /// so the walk finds none) adds nothing and erases nothing; one that
    /// found no entry for the child at all ran after the reap and is no
    /// evidence either way. Any other failed walk may have missed a
    /// descendant, so from then on the census is unproven and keeps that
    /// reason, whatever later walks see.
    ///
    /// Bounded: past `bound` distinct sightings the census becomes unproven
    /// ([`Unproven::TooManySightings`]) instead of growing or forgetting
    /// one.
    pub(crate) fn merge(self, fresh: Self, bound: usize) -> Self {
        match (self, fresh) {
            (Self::Snapshot(mut seen), Self::Snapshot(new)) => {
                for identity in new {
                    if !seen.contains(&identity) {
                        seen.push(identity);
                    }
                }
                if seen.len() > bound {
                    Self::Unavailable(Unproven::TooManySightings)
                } else {
                    Self::Snapshot(seen)
                }
            }
            (kept, Self::Unavailable(Unproven::ChildEntryMissing))
            | (Self::Unavailable(Unproven::ChildEntryMissing), kept) => kept,
            (Self::Unavailable(reason), _) | (_, Self::Unavailable(reason)) => {
                Self::Unavailable(reason)
            }
        }
    }

    /// What a child that exited on its own left behind, read without
    /// signalling anything (see [`Leftovers`]). Called after the child's
    /// reap, like [`Self::settle`]. `trusted` are the group members read
    /// while the exited child was still an unreaped zombie
    /// ([`exit_group_census`]): like this census's own sightings, they may
    /// become [`Leftovers::members`].
    pub(crate) fn leftovers(&self, pgid: Pid, trusted: &[Identity]) -> Leftovers {
        self.leftovers_in(Path::new(PROC_ROOT), pgid, trusted)
    }

    fn leftovers_in(&self, proc_root: &Path, pgid: Pid, trusted: &[Identity]) -> Leftovers {
        let mut found = Leftovers {
            unproven: None,
            escaped: Vec::new(),
            members: Vec::new(),
        };
        let table = match read_table(proc_root) {
            Ok(table) => table,
            Err(reason) => {
                found.unproven = Some(reason);
                return found;
            }
        };
        match self {
            Self::Unavailable(reason) => found.unproven = Some(*reason),
            Self::Snapshot(recorded) => {
                for identity in recorded {
                    let Some(stat) = table.get(&identity.pid) else {
                        continue;
                    };
                    if stat.starttime != identity.starttime || stat.state == ZOMBIE_STATE {
                        continue;
                    }
                    found
                        .unproven
                        .get_or_insert(Unproven::DescendantOutlivedChild);
                    if stat.pgrp == pgid {
                        // Sighted while the child lived, and still in its
                        // group: such a process proves the group id still
                        // names the original group.
                        found.members.push(*identity);
                    } else {
                        let comm = read_comm(proc_root, identity.pid)
                            .unwrap_or_else(|| UNKNOWN_COMM.to_string());
                        found.escaped.push((identity.pid, comm));
                    }
                }
            }
        }
        // So does one read in the group while the zombie child still held
        // the group's id, if it is still there with the same start time.
        for identity in trusted {
            let in_group = table.get(&identity.pid).is_some_and(|stat| {
                stat.starttime == identity.starttime
                    && stat.state != ZOMBIE_STATE
                    && stat.pgrp == pgid
            });
            if in_group && !found.members.contains(identity) {
                found.members.push(*identity);
            }
        }
        found.members.sort_by_key(|identity| identity.pid.as_raw());
        // Anything in the group makes the verdict uncertain, even a process
        // first seen now, after the reap: once the reaped child's group has
        // emptied, its id can name an unrelated group. Reporting it is
        // harmless; it is never recorded as a member, since it cannot prove
        // the group is the original one.
        if table
            .values()
            .any(|stat| stat.pgrp == pgid && stat.state != ZOMBIE_STATE)
        {
            found.unproven.get_or_insert(Unproven::GroupNotEmpty);
        }
        found
    }

    /// Sweep whatever survived, then answer what the caller may honestly
    /// report: `reaped` (the state the direct child's own reap produced)
    /// only when every recorded process is proven gone and `pgid`'s group
    /// is empty, and [`ProcessTerminalState::OrphanRiskUncertain`]
    /// otherwise.
    ///
    /// Must be called *after* the direct child has been reaped: until then
    /// the child is in its own process group and the group check can only
    /// report it as a survivor of itself.
    pub(crate) fn settle(&self, pgid: Pid, reaped: ProcessTerminalState) -> ProcessTerminalState {
        match self.prove(Path::new(PROC_ROOT), pgid) {
            Ok(()) => reaped,
            Err(reason) => {
                tracing::warn!(
                    pgid = pgid.as_raw(),
                    %reason,
                    "a stopped child's descendants are not proven gone; orphan-risk/uncertain"
                );
                ProcessTerminalState::OrphanRiskUncertain
            }
        }
    }

    /// Every identity `own` and `others` recorded, `own`'s first and at most
    /// `bound` in all, as one snapshot, with whether the evidence is
    /// incomplete: some census was unavailable, or identities were dropped
    /// at the bound. Unlike [`Self::merge`] an unavailable census never
    /// discards what the others recorded: the identities stay sweepable and
    /// the flag only keeps the verdict from being clean.
    pub(crate) fn union_of(own: &Self, others: &[Self], bound: usize) -> (Self, bool) {
        let mut identities: Vec<Identity> = Vec::new();
        let mut incomplete = false;
        for census in std::iter::once(own).chain(others) {
            match census {
                Self::Snapshot(seen) => {
                    for identity in seen {
                        if identities.contains(identity) {
                            continue;
                        }
                        if identities.len() >= bound {
                            incomplete = true;
                        } else {
                            identities.push(*identity);
                        }
                    }
                }
                Self::Unavailable(_) => incomplete = true,
            }
        }
        (Self::Snapshot(identities), incomplete)
    }

    /// The `(pid, starttime)` pairs this census recorded; none when it is
    /// unavailable.
    pub(crate) fn identities(&self) -> &[Identity] {
        match self {
            Self::Snapshot(recorded) => recorded,
            Self::Unavailable(_) => &[],
        }
    }

    /// Terminate whatever this census recorded that is still running, as
    /// [`Self::settle`] does, without the group check: `true` only when
    /// every recorded process is proven gone. For a stop that adopted
    /// another stop's verdict and must still cover its own sightings.
    pub(crate) fn sweep_survivors(&self) -> bool {
        match self {
            Self::Snapshot(recorded) => sweep(Path::new(PROC_ROOT), recorded).is_ok(),
            Self::Unavailable(_) => false,
        }
    }

    fn prove(&self, proc_root: &Path, pgid: Pid) -> Result<(), Unproven> {
        let recorded = match self {
            Self::Snapshot(recorded) => recorded,
            Self::Unavailable(reason) => return Err(*reason),
        };
        sweep(proc_root, recorded)?;
        if group_survivors_in(proc_root, pgid)?.is_empty() {
            Ok(())
        } else {
            Err(Unproven::GroupNotEmpty)
        }
    }
}

/// Terminate every recorded process still running, `SIGTERM` first and
/// `SIGKILL` second, each round re-verifying `(pid, starttime)` immediately
/// before it signals anything.
///
/// Bounded by construction: exactly two signal rounds, each followed by at
/// most one [`SWEEP_GRACE`], and one final classification. There is no
/// "until clean" loop.
///
/// A signal error other than `ESRCH` is remembered, not returned at once:
/// every other survivor of the round is still signalled and the `SIGKILL`
/// round still runs. The sweep then ends with
/// [`Unproven::SignalFailed`], so the verdict stays `OrphanRiskUncertain`
/// (#321).
fn sweep(proc_root: &Path, recorded: &[Identity]) -> Result<(), Unproven> {
    sweep_with(proc_root, recorded, &mut |pid, signal| kill(pid, signal))
}

/// [`sweep`] with the signal injected, so a test can make one recorded
/// process unsignallable (`EPERM`, as a root-owned descendant after `sudo`
/// is) without needing such a process.
fn sweep_with(
    proc_root: &Path,
    recorded: &[Identity],
    send: &mut dyn FnMut(Pid, Signal) -> nix::Result<()>,
) -> Result<(), Unproven> {
    // The first signal error, kept to the end: a survivor that cannot be
    // signalled must not leave another one unsignalled, nor skip the
    // SIGKILL round. It is the verdict's reason whatever the final read
    // finds, because it is the failure that left the termination unproven.
    let mut failed: Option<Errno> = None;
    for signal in [Signal::SIGTERM, Signal::SIGKILL] {
        // Re-read immediately before signalling, every round: this is what
        // keeps a recycled pid from being signalled, and it is also the
        // module's irreducible residual -- the pid could in principle be
        // recycled between this read and the `kill` below.
        let survivors = survivors_in(proc_root, recorded)?;
        if survivors.is_empty() {
            return failed.map_or(Ok(()), |errno| Err(Unproven::SignalFailed(errno)));
        }
        for identity in &survivors {
            match send(identity.pid, signal) {
                // ESRCH: it died between the read above and this signal.
                Ok(()) | Err(Errno::ESRCH) => {}
                Err(errno) => {
                    failed.get_or_insert(errno);
                }
            }
        }
        wait_out_grace(proc_root, recorded);
    }
    let remaining = survivors_in(proc_root, recorded)?;
    match (failed, remaining.is_empty()) {
        (Some(errno), _) => Err(Unproven::SignalFailed(errno)),
        (None, true) => Ok(()),
        (None, false) => Err(Unproven::DescendantStillRunning),
    }
}

/// `SIGKILL` at once every process of `recorded` still running as recorded
/// (same pid, same start time, not a zombie), each re-read right before
/// its own signal (one that cannot be read is skipped, with a log line),
/// and wait for none of them: the supervisor's shutdown, which must
/// end what is provably its own before the process exits, within its bound.
/// Never a process-group signal, and nothing not recorded. Returns how
/// many were signalled.
pub(crate) fn kill_recorded(recorded: &[Identity]) -> usize {
    kill_recorded_with(Path::new(PROC_ROOT), recorded, &mut |pid, signal| {
        kill(pid, signal)
    })
}

fn kill_recorded_with(
    proc_root: &Path,
    recorded: &[Identity],
    send: &mut dyn FnMut(Pid, Signal) -> nix::Result<()>,
) -> usize {
    let mut signalled = 0;
    for identity in recorded {
        // Read right before this one signal, never as a batch: a process
        // that ended, or whose pid a new process took, since the previous
        // send is not signalled. What remains is the few microseconds
        // between this read and the `kill` (no pidfd is used).
        match read_stat(proc_root, identity.pid) {
            Ok(Some(stat))
                if stat.starttime == identity.starttime && stat.state != ZOMBIE_STATE =>
            {
                match send(identity.pid, Signal::SIGKILL) {
                    Ok(()) => signalled += 1,
                    Err(Errno::ESRCH) => {}
                    Err(errno) => tracing::warn!(
                        pid = identity.pid.as_raw(),
                        %errno,
                        "SIGKILL of a recorded descendant at shutdown failed"
                    ),
                }
            }
            Ok(_) => {}
            // Only this one is skipped: the others are still read and
            // signalled.
            Err(reason) => tracing::warn!(
                pid = identity.pid.as_raw(),
                %reason,
                "a recorded descendant could not be read at shutdown; not signalled"
            ),
        }
    }
    signalled
}

/// Poll until nothing recorded is running any more, or [`SWEEP_GRACE`]
/// elapses -- whichever comes first. A read failure is not resolved here:
/// the caller's next [`survivors_in`] reports it.
fn wait_out_grace(proc_root: &Path, recorded: &[Identity]) {
    let start = Instant::now();
    loop {
        if matches!(survivors_in(proc_root, recorded), Ok(ref survivors) if survivors.is_empty()) {
            return;
        }
        let elapsed = start.elapsed();
        if elapsed >= SWEEP_GRACE {
            return;
        }
        std::thread::sleep(SWEEP_POLL.min(SWEEP_GRACE.saturating_sub(elapsed)));
    }
}

/// Which of `recorded` are still running: still present, still the same
/// `(pid, starttime)`, and not already a zombie.
///
/// A vanished entry is a conclusive answer (that pid is not running), but
/// an entry that exists and cannot be read is not evidence of anything --
/// that is an error, never an empty result.
fn survivors_in(proc_root: &Path, recorded: &[Identity]) -> Result<Vec<Identity>, Unproven> {
    let mut survivors = Vec::new();
    for identity in recorded {
        match read_stat(proc_root, identity.pid) {
            Ok(Some(stat))
                if stat.starttime == identity.starttime && stat.state != ZOMBIE_STATE =>
            {
                survivors.push(*identity);
            }
            // Gone, recycled into a different process, or already a
            // zombie: in every one of those the recorded process itself is
            // no longer running, and none of them may be signalled.
            Ok(_) => {}
            Err(reason) => return Err(reason),
        }
    }
    Ok(survivors)
}

/// Every process still in `pgid`'s process group, excluding zombies.
///
/// The census cannot see a descendant spawned after its snapshot, but one
/// that stayed in the group is still visible here -- which is why this
/// check exists on top of the census rather than instead of it.
fn group_survivors_in(proc_root: &Path, pgid: Pid) -> Result<Vec<Pid>, Unproven> {
    Ok(read_table(proc_root)?
        .into_iter()
        .filter(|(_, stat)| stat.pgrp == pgid && stat.state != ZOMBIE_STATE)
        .map(|(pid, _)| pid)
        .collect())
}

/// Whether `pgid` is provably still the process group `members` were
/// recorded in: at least one of them is still running, with its recorded
/// start time, inside that group.
///
/// Only then may the group be signalled by its id after the child's reap.
/// A process-group id is not reused while any process is still in that
/// group, but once the group is empty its id (the reaped child's pid) can
/// be handed to an unrelated process that starts a group of its own. So
/// `members` must hold only identities the census sighted while the child
/// lived, or read in its group while the exited child was still an
/// unreaped zombie holding that id ([`Leftovers::members`]): a process
/// first seen in the group after the reap may belong to such an unrelated
/// group, and the check would then vouch for the very group it must
/// refuse. A member that cannot be
/// read is not evidence: it does not count. As with [`sweep`], the member
/// could in principle leave the group between this read and the signal
/// that follows it.
pub(crate) fn member_still_in_group(pgid: Pid, members: &[Identity]) -> bool {
    member_still_in_group_in(Path::new(PROC_ROOT), pgid, members)
}

fn member_still_in_group_in(proc_root: &Path, pgid: Pid, members: &[Identity]) -> bool {
    members.iter().any(|identity| {
        matches!(
            read_stat(proc_root, identity.pid),
            Ok(Some(stat)) if stat.starttime == identity.starttime
                && stat.state != ZOMBIE_STATE
                && stat.pgrp == pgid
        )
    })
}

/// The processes in `child`'s process group, read while `child` has exited
/// but is not yet reaped: every one of them, with its start time, may
/// later authorize signalling that group, exactly like a sighting made while
/// the child lived ([`Leftovers::members`]).
///
/// The caller detects the exit without reaping (`waitid` with `WNOWAIT`)
/// and reaps only after this walk. Until then the zombie holds its pid,
/// which is also its group's id, so no other process can have been given
/// that id: whatever this walk finds in the group is in the original group.
/// The walk trusts no one unless it sees the child itself as a zombie with
/// the start time `started` recorded for it at spawn ([`start_time`]) --
/// still running, it has not exited; gone, its pid may already be reused;
/// a zombie with another start time is another process, given the pid
/// after a reap this supervisor did not make (a foreign reaper in the host
/// process); with no start time recorded, nothing proves which process the
/// zombie is -- and the zombie itself is never a member.
///
/// Cost (#197): this is one full walk, and it runs before every reap, so it
/// adds that walk to the end of every run that exits on its own. Measured
/// with `tests/census_cost.rs` (release build, about 1,400 host processes):
/// about 20 ms, growing with the host's process count, out of a median of
/// about 67 ms from spawn to the `State` frame of `sh -c 'echo x'`.
/// Accepted, with a budget of one walk: a group's members cannot be listed
/// without reading every process, and the walk is what lets a later Stop
/// signal a group whose descendant outlived the child. The refresh still in
/// flight that the reaper may adopt first adds the rest of its walk, and
/// one more walk when the walk in flight started before that refresh was
/// requested (`IN_FLIGHT_REFRESH_WAIT` caps the wait at 1 s).
pub(crate) fn exit_group_census(child: Pid, started: Option<u64>) -> Vec<Identity> {
    exit_group_census_in(Path::new(PROC_ROOT), child, started)
}

fn exit_group_census_in(proc_root: &Path, child: Pid, started: Option<u64>) -> Vec<Identity> {
    let Ok(table) = read_table(proc_root) else {
        return Vec::new();
    };
    // Not seen as the child's own zombie -- still running, gone, or another
    // process under its pid -- proves nothing.
    if table
        .get(&child)
        .is_none_or(|stat| stat.state != ZOMBIE_STATE || Some(stat.starttime) != started)
    {
        return Vec::new();
    }
    let mut members: Vec<Identity> = table
        .iter()
        .filter(|(pid, stat)| **pid != child && stat.pgrp == child && stat.state != ZOMBIE_STATE)
        .map(|(pid, stat)| Identity {
            pid: *pid,
            starttime: stat.starttime,
        })
        .collect();
    members.sort_by_key(|identity| identity.pid.as_raw());
    members
}

/// The start time (`proc(5)` field 22) of `pid`, if its entry can be read.
///
/// Read for the child right after spawn: until this supervisor reaps it,
/// the child (or its zombie) keeps its pid, so the value read then is the
/// child's own, and the exit census compares the zombie's against it
/// ([`exit_group_census`]).
pub(crate) fn start_time(pid: Pid) -> Option<u64> {
    start_time_in(Path::new(PROC_ROOT), pid)
}

/// The identity of the running process `pid`, for the supervisor's tests.
#[cfg(test)]
pub(crate) fn identity_of(pid: Pid) -> Identity {
    Identity {
        pid,
        starttime: start_time(pid).expect("the process runs"),
    }
}

fn start_time_in(proc_root: &Path, pid: Pid) -> Option<u64> {
    read_stat(proc_root, pid)
        .ok()
        .flatten()
        .map(|stat| stat.starttime)
}

/// The command name (`proc(5)` field 2, `comm`) of `pid`, if it can still
/// be read: the executable's file name, never its path, cut at 15 bytes by
/// the kernel.
fn read_comm(proc_root: &Path, pid: Pid) -> Option<String> {
    let contents =
        std::fs::read_to_string(proc_root.join(pid.as_raw().to_string()).join("stat")).ok()?;
    parse_comm(&contents)
}

/// `comm` sits between the line's first `(` and its *last* `)`: it can
/// itself contain both (see [`parse_stat`]).
fn parse_comm(contents: &str) -> Option<String> {
    let open = contents.find('(')?;
    let close = contents.rfind(')')?;
    contents.get(open + 1..close).map(str::to_string)
}

/// Read and parse one `/proc/<pid>/stat`, or `Ok(None)` if that process
/// has vanished.
fn read_stat(proc_root: &Path, pid: Pid) -> Result<Option<Stat>, Unproven> {
    match std::fs::read_to_string(proc_root.join(pid.as_raw().to_string()).join("stat")) {
        Ok(contents) => parse_stat(&contents)
            .map(Some)
            .ok_or(Unproven::EntryUnreadable),
        Err(error) if is_vanished(&error) => Ok(None),
        Err(_) => Err(Unproven::EntryUnreadable),
    }
}

/// Whether this read failed because the process is simply not there any
/// more. `/proc` reports that two ways: the entry is already gone
/// (`ENOENT`), or it was opened just as the task exited and the read
/// itself reports `ESRCH`.
fn is_vanished(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::NotFound
        || error.raw_os_error() == Some(Errno::ESRCH as i32)
}

/// Snapshot every numeric `/proc/<pid>` entry.
///
/// An entry that vanishes mid-walk is skipped rather than fatal: processes
/// exit constantly, and treating every one of them as a failure would make
/// every stop on a busy machine report `orphan-risk/uncertain` for no real
/// reason. The residual that skipping accepts is named in this module's own
/// header: a descendant that exits mid-walk may leave a *reparented* child
/// this walk can no longer link to the census root.
fn read_table(proc_root: &Path) -> Result<HashMap<Pid, Stat>, Unproven> {
    let mut table = HashMap::new();
    for entry in std::fs::read_dir(proc_root).map_err(|_| Unproven::ProcUnreadable)? {
        let entry = entry.map_err(|_| Unproven::ProcUnreadable)?;
        // `/proc` also holds non-numeric entries (`self`, `meminfo`, ...);
        // only the numeric ones are processes.
        let Some(raw) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<i32>().ok())
        else {
            continue;
        };
        let pid = Pid::from_raw(raw);
        if let Some(stat) = read_stat(proc_root, pid)? {
            table.insert(pid, stat);
        }
    }
    Ok(table)
}

/// Every transitive descendant of `root` in `table`, `root` itself
/// excluded.
///
/// Breadth-first over a `visited` set, so an internally inconsistent
/// snapshot (each `/proc` entry is read separately, and the process tree
/// changes underneath) can never produce an unbounded walk.
fn descendants_of(table: &HashMap<Pid, Stat>, root: Pid) -> Vec<Identity> {
    let mut children: HashMap<Pid, Vec<Pid>> = HashMap::new();
    for (pid, stat) in table {
        children.entry(stat.ppid).or_default().push(*pid);
    }

    let mut found = Vec::new();
    let mut visited: HashSet<Pid> = HashSet::from([root]);
    let mut queue: VecDeque<Pid> = VecDeque::from([root]);
    while let Some(current) = queue.pop_front() {
        for child in children.get(&current).into_iter().flatten() {
            if !visited.insert(*child) {
                continue;
            }
            if let Some(stat) = table.get(child) {
                found.push(Identity {
                    pid: *child,
                    starttime: stat.starttime,
                });
            }
            queue.push_back(*child);
        }
    }
    found
}

/// Parse the fields this module needs out of one `/proc/<pid>/stat`.
///
/// `comm` (field 2) can itself contain spaces and `)`, so per `proc(5)` the
/// only reliable way to skip it is the line's *last* `)`. After it, field
/// 3 (`state`) sits at index 0, so `proc(5)`'s field N is at index N - 3.
fn parse_stat(contents: &str) -> Option<Stat> {
    let fields: Vec<&str> = contents
        .get(contents.rfind(')')? + 1..)?
        .split_whitespace()
        .collect();
    Some(Stat {
        state: fields.first()?.chars().next()?,
        ppid: Pid::from_raw(fields.get(1)?.parse().ok()?),
        pgrp: Pid::from_raw(fields.get(2)?.parse().ok()?),
        starttime: fields.get(19)?.parse().ok()?,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};

    use nix::unistd::Pid;

    use omnifrons_app::ProcessTerminalState;

    use super::{
        Census, Identity, Stat, Unproven, descendants_of, exit_group_census_in,
        member_still_in_group_in, parse_comm, parse_stat, read_stat, survivors_in, sweep_with,
    };

    /// The bound the supervisor runs with.
    const BOUND: usize = crate::CENSUS_SIGHTINGS_BOUND;

    /// A throwaway directory holding a synthetic `/proc` tree, so the
    /// census and the survivor probe can be exercised over entries that
    /// would be impossible to arrange reliably with real processes -- a
    /// recycled pid above all. Hand-rolled, matching this crate's existing
    /// test helpers (`tests/outbox_launch.rs`), rather than adding a
    /// dependency.
    struct ProcRoot(PathBuf);

    impl ProcRoot {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "omnifrons-proc-{label}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("the synthetic proc root must be creatable");
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        /// Write one synthetic `/proc/<pid>/stat`.
        fn entry(
            &self,
            process: i32,
            state: char,
            parent: i32,
            group: i32,
            starttime: u64,
        ) -> &Self {
            let dir = self.0.join(process.to_string());
            std::fs::create_dir_all(&dir).expect("a synthetic entry directory must be creatable");
            std::fs::write(
                dir.join("stat"),
                stat_line(process, state, parent, group, starttime),
            )
            .expect("a synthetic stat file must be writable");
            self
        }

        /// Write a `/proc/<pid>` entry whose `stat` cannot be read: a
        /// directory where the file should be, which fails with something
        /// other than "not found".
        fn unreadable_entry(&self, process: i32) -> &Self {
            std::fs::create_dir_all(self.0.join(process.to_string()).join("stat"))
                .expect("the unreadable entry must be creatable");
            self
        }
    }

    impl Drop for ProcRoot {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A `/proc/<pid>/stat` line shaped like the real thing: pid, `(comm)`,
    /// then `state ppid pgrp session ...` through `starttime`, which
    /// `proc(5)` puts at field 22 -- index 19 of the remainder, hence the
    /// twelve filler fields.
    fn stat_line(process: i32, state: char, parent: i32, group: i32, starttime: u64) -> String {
        let filler = "0 ".repeat(12);
        format!(
            "{process} (fake-agent) {state} {parent} {group} {group} 0 -1 4194304 \
             {filler}{starttime} 0 0 0"
        )
    }

    fn pid(raw: i32) -> Pid {
        Pid::from_raw(raw)
    }

    fn identity(raw: i32, starttime: u64) -> Identity {
        Identity {
            pid: pid(raw),
            starttime,
        }
    }

    fn table(entries: &[(i32, char, i32, i32, u64)]) -> HashMap<Pid, Stat> {
        entries
            .iter()
            .map(|&(raw, state, ppid, pgrp, starttime)| {
                (
                    pid(raw),
                    Stat {
                        state,
                        ppid: pid(ppid),
                        pgrp: pid(pgrp),
                        starttime,
                    },
                )
            })
            .collect()
    }

    #[test]
    fn parse_stat_reads_state_ppid_pgrp_and_starttime() {
        let parsed = parse_stat(&stat_line(4242, 'S', 17, 4200, 999_888))
            .expect("a well-formed stat line must parse");
        assert_eq!(
            parsed,
            Stat {
                state: 'S',
                ppid: pid(17),
                pgrp: pid(4200),
                starttime: 999_888,
            }
        );
    }

    /// `comm` can itself contain spaces and `)` (`proc(5)`); only the
    /// line's *last* `)` reliably marks its end.
    #[test]
    fn parse_stat_survives_a_comm_containing_spaces_and_parens() {
        let filler = "0 ".repeat(12);
        let line = format!("77 (cmd) with ) parens) R 1 55 55 0 -1 0 {filler}555000 0 0 0");
        let parsed = parse_stat(&line).expect("the last paren must delimit comm");
        assert_eq!(parsed.state, 'R');
        assert_eq!(parsed.ppid, pid(1));
        assert_eq!(parsed.pgrp, pid(55));
        assert_eq!(parsed.starttime, 555_000);
    }

    #[test]
    fn parse_stat_rejects_a_line_without_the_fields_it_needs() {
        assert_eq!(parse_stat("1 (init) S 0 1 1"), None);
        assert_eq!(parse_stat("no parens here at all"), None);
    }

    /// The census is the whole parent chain, not just direct children: a
    /// grandchild is exactly what a shell-wrapped agent leaves behind.
    #[test]
    fn descendants_of_collects_the_whole_parent_chain_and_excludes_the_root() {
        let table = table(&[
            (100, 'S', 1, 100, 10),
            (101, 'S', 100, 100, 11),
            (102, 'S', 101, 102, 12),
            (200, 'S', 1, 200, 20),
        ]);

        let mut found = descendants_of(&table, pid(100));
        found.sort_by_key(|entry| entry.pid.as_raw());

        assert_eq!(found, vec![identity(101, 11), identity(102, 12)]);
    }

    /// A `/proc` snapshot is read entry by entry and can be internally
    /// inconsistent; the walk must still terminate.
    #[test]
    fn descendants_of_terminates_on_a_cyclic_table() {
        let table = table(&[
            (100, 'S', 101, 100, 10),
            (101, 'S', 100, 100, 11),
            (102, 'S', 101, 100, 12),
        ]);

        let mut found = descendants_of(&table, pid(100));
        found.sort_by_key(|entry| entry.pid.as_raw());

        assert_eq!(found, vec![identity(101, 11), identity(102, 12)]);
    }

    #[test]
    fn take_in_snapshots_the_childs_descendants() {
        let root = ProcRoot::new("snapshot");
        root.entry(100, 'S', 1, 100, 10)
            .entry(101, 'S', 100, 101, 11)
            .entry(200, 'S', 1, 200, 20);

        let Census::Snapshot(recorded) = Census::take_in(root.path(), pid(100)) else {
            panic!("a readable proc root containing the child must yield a snapshot")
        };

        assert_eq!(recorded, vec![identity(101, 11)]);
    }

    /// The child has no `/proc` entry to walk down from, so nothing can be
    /// enumerated: its descendants (if any) are unaccounted for, which is
    /// the definition of unproven -- never a clean stop.
    #[test]
    fn take_in_refuses_to_census_a_child_with_no_proc_entry() {
        let root = ProcRoot::new("child-missing");
        root.entry(200, 'S', 1, 200, 20);

        assert!(matches!(
            Census::take_in(root.path(), pid(100)),
            Census::Unavailable(Unproven::ChildEntryMissing)
        ));
    }

    #[test]
    fn take_in_refuses_to_census_an_unreadable_proc() {
        let missing = Path::new("/nonexistent-omnifrons-proc-root");

        assert!(matches!(
            Census::take_in(missing, pid(100)),
            Census::Unavailable(Unproven::ProcUnreadable)
        ));
    }

    /// One `/proc` entry that exists but cannot be read means one live
    /// process that could not be classified -- possibly a descendant.
    #[test]
    fn take_in_refuses_to_census_past_an_unreadable_entry() {
        let root = ProcRoot::new("entry-unreadable");
        root.entry(100, 'S', 1, 100, 10).unreadable_entry(101);

        assert!(matches!(
            Census::take_in(root.path(), pid(100)),
            Census::Unavailable(Unproven::EntryUnreadable)
        ));
    }

    /// The pid-reuse guard: the recorded pid is present, but it is a
    /// different process now, so the recorded one is gone -- and the pid
    /// that replaced it is a stranger that must never be signalled.
    #[test]
    fn survivors_in_never_reports_a_recycled_pid_as_a_survivor() {
        let root = ProcRoot::new("recycled");
        root.entry(4242, 'S', 1, 4242, 999_999);

        let survivors = survivors_in(root.path(), &[identity(4242, 111)])
            .expect("a readable entry must be classifiable");

        assert!(
            survivors.is_empty(),
            "a pid whose starttime changed is a different process: it is neither a survivor \
             nor something this code may ever signal"
        );
    }

    #[test]
    fn survivors_in_reports_a_vanished_entry_as_gone() {
        let root = ProcRoot::new("vanished");

        let survivors = survivors_in(root.path(), &[identity(4242, 111)])
            .expect("an absent entry is a conclusive answer: that pid is not running");

        assert!(survivors.is_empty());
    }

    /// A zombie has already terminated; it is simply waiting to be reaped
    /// by a parent that this stop has usually just killed. Nothing is left
    /// running, so it is not a survivor -- and signalling it would be a
    /// no-op anyway.
    #[test]
    fn survivors_in_treats_a_zombie_as_terminated() {
        let root = ProcRoot::new("zombie");
        root.entry(4242, 'Z', 1, 4242, 111);

        let survivors =
            survivors_in(root.path(), &[identity(4242, 111)]).expect("a zombie is classifiable");

        assert!(survivors.is_empty());
    }

    #[test]
    fn survivors_in_still_reports_a_live_recorded_process() {
        let root = ProcRoot::new("alive");
        root.entry(4242, 'S', 1, 4242, 111);

        let survivors =
            survivors_in(root.path(), &[identity(4242, 111)]).expect("a live entry is readable");

        assert_eq!(survivors, vec![identity(4242, 111)]);
    }

    /// An entry that cannot be read is not evidence of anything: it must
    /// never be reported as "gone".
    #[test]
    fn survivors_in_refuses_to_conclude_from_an_unreadable_entry() {
        let root = ProcRoot::new("probe-unreadable");
        root.unreadable_entry(4242);

        assert_eq!(
            survivors_in(root.path(), &[identity(4242, 111)]),
            Err(Unproven::EntryUnreadable)
        );
    }

    /// Every unavailable census settles as `orphan-risk/uncertain`, never
    /// as the clean state the reap alone would have suggested.
    #[test]
    fn an_unavailable_census_never_settles_as_a_clean_stop() {
        for reason in [
            Unproven::ProcUnreadable,
            Unproven::EntryUnreadable,
            Unproven::ChildEntryMissing,
        ] {
            let census = Census::Unavailable(reason);
            assert_eq!(
                census.prove(Path::new("/nonexistent-omnifrons-proc-root"), pid(100)),
                Err(reason)
            );
            assert_eq!(
                census.settle(pid(100), ProcessTerminalState::Exited { code: Some(0) }),
                ProcessTerminalState::OrphanRiskUncertain,
                "an unprovable census must never be reported as a clean stop"
            );
        }
    }

    /// A census with nothing recorded still has to prove the process group
    /// itself is empty before a clean stop is honest.
    #[test]
    fn an_empty_census_still_checks_the_group() {
        let census = Census::Snapshot(Vec::new());
        let root = ProcRoot::new("group-survivor");
        root.entry(100, 'S', 1, 100, 10);

        assert_eq!(
            census.prove(root.path(), pid(100)),
            Err(Unproven::GroupNotEmpty),
            "a process still in the stopped child's group is an escapee the census missed"
        );
    }

    #[test]
    fn an_empty_group_and_an_empty_census_prove_a_clean_stop() {
        let census = Census::Snapshot(Vec::new());
        let root = ProcRoot::new("group-empty");
        root.entry(200, 'S', 1, 200, 20);

        assert_eq!(census.prove(root.path(), pid(100)), Ok(()));
    }

    /// A terminated-but-unreaped group member is not a running process:
    /// it must not block a clean stop.
    #[test]
    fn a_zombie_group_member_does_not_block_a_clean_stop() {
        let census = Census::Snapshot(Vec::new());
        let root = ProcRoot::new("group-zombie");
        root.entry(100, 'Z', 1, 100, 10);

        assert_eq!(census.prove(root.path(), pid(100)), Ok(()));
    }

    /// The census records sightings: a walk taken once the child is an
    /// unreaped zombie finds no descendant (they were reparented at its
    /// exit), and that must never erase the descendant an earlier walk saw.
    #[test]
    fn a_walk_of_the_zombie_child_never_erases_an_earlier_sighting() {
        let root = ProcRoot::new("zombie-walk");
        root.entry(100, 'S', 1, 100, 10)
            .entry(101, 'S', 100, 101, 11);
        let alive = Census::take_in(root.path(), pid(100));

        root.entry(100, 'Z', 1, 100, 10).entry(101, 'S', 1, 101, 11);
        let zombie = Census::take_in(root.path(), pid(100));

        let Census::Snapshot(recorded) = alive.merge(zombie, BOUND) else {
            panic!("two readable walks must merge into a snapshot")
        };
        assert_eq!(recorded, vec![identity(101, 11)]);
    }

    /// #199: a Stop whose walk finds the child already exited folds in the
    /// census recorded while it lived: the helper that left the group and
    /// was reparented is kept for the sweep, a sighting no longer alive is
    /// forgotten, and the zombie's own walk adds nothing.
    #[test]
    fn a_stop_census_of_the_zombie_child_folds_the_recorded_census() {
        let root = ProcRoot::new("stop-zombie");
        root.entry(100, 'Z', 1, 100, 10)
            .entry(101, 'S', 1, 101, 11)
            .entry(200, 'S', 1, 200, 20);
        let recorded = Census::Snapshot(vec![identity(101, 11), identity(102, 12)]);

        let Census::Snapshot(census) =
            Census::take_at_stop_in(root.path(), pid(100), move || Some(recorded), BOUND)
        else {
            panic!("a readable walk of the zombie child must yield a snapshot")
        };
        assert_eq!(census, vec![identity(101, 11)]);

        let Census::Snapshot(unrecorded) =
            Census::take_at_stop_in(root.path(), pid(100), || None, BOUND)
        else {
            panic!("a readable walk of the zombie child must yield a snapshot")
        };
        assert!(unrecorded.is_empty(), "nothing links to the zombie child");
    }

    /// #199: a recorded census that proves nothing makes the Stop's census
    /// prove nothing too once the child has exited, as the self-exit
    /// verdict would.
    #[test]
    fn a_stop_census_of_the_zombie_child_keeps_a_recorded_census_that_proves_nothing() {
        let root = ProcRoot::new("stop-zombie-unproven");
        root.entry(100, 'Z', 1, 100, 10).entry(101, 'S', 1, 101, 11);
        let recorded = Census::Unavailable(Unproven::TooManySightings);

        let census = Census::take_at_stop_in(root.path(), pid(100), move || Some(recorded), BOUND);

        assert!(matches!(
            census,
            Census::Unavailable(Unproven::TooManySightings)
        ));
    }

    /// #199: while the child is alive, a Stop keeps the census of its own
    /// walk, as before, and never reads the recorded census.
    #[test]
    fn a_stop_census_of_a_live_child_keeps_its_own_walk() {
        let root = ProcRoot::new("stop-alive");
        root.entry(100, 'S', 1, 100, 10)
            .entry(101, 'S', 1, 101, 11)
            .entry(102, 'S', 100, 100, 12);

        let Census::Snapshot(census) = Census::take_at_stop_in(
            root.path(),
            pid(100),
            || panic!("a Stop on a live child must not read the recorded census"),
            BOUND,
        ) else {
            panic!("a readable walk of the live child must yield a snapshot")
        };
        assert_eq!(census, vec![identity(102, 12)]);
    }

    /// A refresh forgets every recorded sighting that is no longer alive --
    /// gone, a recycled pid with another start time, or a zombie -- so the
    /// bound counts only descendants alive at once: more finished sightings
    /// than the bound, plus a live one, stays a proven snapshot. A walk of
    /// the zombie child still erases nothing that is alive.
    #[test]
    fn a_refresh_forgets_dead_sightings_so_the_bound_counts_only_the_living() {
        let root = ProcRoot::new("refresh-prune");
        root.entry(100, 'Z', 1, 100, 10) // the child: exited, not yet reaped
            .entry(101, 'S', 1, 101, 11) // escaped earlier, still running
            .entry(102, 'S', 1, 100, 99) // pid 102 recycled by another process
            .entry(103, 'Z', 1, 100, 13); // finished, not yet reaped
        let finished = BOUND + 10;
        let mut recorded: Vec<Identity> = (0..finished)
            .map(|n| {
                let raw = 10_000 + i32::try_from(n).expect("a small test pid");
                identity(raw, u64::try_from(n).expect("a small start time"))
            })
            .collect();
        recorded.extend([identity(101, 11), identity(102, 12), identity(103, 13)]);

        let refreshed = Census::Snapshot(recorded).refresh_in(root.path(), pid(100), BOUND);

        let Census::Snapshot(kept) = refreshed else {
            panic!("finished descendants must not leave the census unproven")
        };
        assert_eq!(kept, vec![identity(101, 11)]);
    }

    /// Two walks merge as a union without duplicates; a walk that found no
    /// entry for the child changes nothing; any other failed walk leaves
    /// the census unproven for good.
    #[test]
    fn merge_is_a_union_and_only_a_failed_walk_other_than_a_missing_child_sticks() {
        let first = Census::Snapshot(vec![identity(101, 11)]);
        let second = Census::Snapshot(vec![identity(101, 11), identity(102, 12)]);
        let Census::Snapshot(union) = first.merge(second, BOUND) else {
            panic!("two snapshots merge into a snapshot")
        };
        assert_eq!(union, vec![identity(101, 11), identity(102, 12)]);

        let late = Census::Unavailable(Unproven::ChildEntryMissing);
        let Census::Snapshot(kept) = Census::Snapshot(vec![identity(101, 11)]).merge(late, BOUND)
        else {
            panic!("a walk after the reap must not erase the snapshot")
        };
        assert_eq!(kept, vec![identity(101, 11)]);

        let unreadable = Census::Unavailable(Unproven::EntryUnreadable);
        let after = Census::Snapshot(vec![identity(101, 11)])
            .merge(unreadable, BOUND)
            .merge(Census::Snapshot(vec![identity(102, 12)]), BOUND);
        assert!(matches!(
            after,
            Census::Unavailable(Unproven::EntryUnreadable)
        ));
    }

    /// A self-exit settle names a recorded descendant that left the group,
    /// counts one still in it, records the group's live members, and
    /// ignores what is gone, recycled, or a zombie.
    #[test]
    fn leftovers_name_an_escaped_descendant_and_record_the_groups_members() {
        let root = ProcRoot::new("leftovers");
        root.entry(101, 'S', 1, 101, 11) // escaped: its own group now
            .entry(102, 'S', 1, 100, 12) // still in the child's group
            .entry(103, 'S', 1, 103, 99) // recycled pid: another process
            .entry(104, 'Z', 1, 104, 14); // a zombie: already terminated
        let census = Census::Snapshot(vec![
            identity(101, 11),
            identity(102, 12),
            identity(103, 13),
            identity(104, 14),
            identity(105, 15), // gone
        ]);

        let found = census.leftovers_in(root.path(), pid(100), &[]);

        assert_eq!(found.escaped, vec![(pid(101), "fake-agent".to_string())]);
        assert_eq!(found.members, vec![identity(102, 12)]);
        assert_eq!(found.unproven, Some(Unproven::DescendantOutlivedChild));
    }

    /// Codex P1 on #196: the child's group emptied and its id was recycled
    /// before the settle, so every process now in "the group" was first seen
    /// after the reap. They still make the verdict `orphan-risk` (reporting
    /// is harmless), but none may be recorded as a member, and Stop's check
    /// must refuse to signal that group.
    #[test]
    fn a_process_first_seen_after_the_reap_never_authorizes_a_group_signal() {
        let root = ProcRoot::new("recycled-group");
        root.entry(100, 'S', 1, 100, 500) // pid 100 recycled: a new group leader
            .entry(301, 'S', 100, 100, 501); // a member of that unrelated group
        // The census saw the original member 102 while the child lived; it
        // is gone now.
        let census = Census::Snapshot(vec![identity(102, 12)]);

        let found = census.leftovers_in(root.path(), pid(100), &[]);

        assert!(
            found.members.is_empty(),
            "a process first seen after the reap was recorded: {:?}",
            found.members
        );
        assert!(!member_still_in_group_in(
            root.path(),
            pid(100),
            &found.members
        ));
        assert_eq!(found.unproven, Some(Unproven::GroupNotEmpty));
    }

    /// A member read in the child's group while the exited child was still
    /// an unreaped zombie (which holds the pid, so the group id cannot have
    /// been reused) authorizes a later group signal; one first seen after
    /// the reap does not.
    #[test]
    fn a_member_read_while_the_child_is_a_zombie_authorizes_and_a_later_one_does_not() {
        let at_exit = ProcRoot::new("zombie-group");
        at_exit
            .entry(100, 'Z', 1, 100, 10) // the exited child, not yet reaped
            .entry(102, 'S', 1, 100, 12) // orphaned at once, still in its group
            .entry(103, 'Z', 1, 100, 13) // already terminated
            .entry(200, 'S', 1, 200, 20); // unrelated
        let trusted = exit_group_census_in(at_exit.path(), pid(100), Some(10));
        assert_eq!(trusted, vec![identity(102, 12)]);

        let after_reap = ProcRoot::new("zombie-group-later");
        after_reap
            .entry(102, 'S', 1, 100, 12)
            .entry(301, 'S', 1, 100, 31); // first seen after the reap
        let found =
            Census::Snapshot(Vec::new()).leftovers_in(after_reap.path(), pid(100), &trusted);

        assert_eq!(found.members, vec![identity(102, 12)]);
        assert!(member_still_in_group_in(
            after_reap.path(),
            pid(100),
            &found.members
        ));
    }

    /// The walk proves nothing unless it sees the child itself as an
    /// unreaped zombie: running (no exit yet) or gone (already reaped, its
    /// pid free for reuse), it trusts no one.
    #[test]
    fn the_exit_census_trusts_no_one_unless_the_child_is_a_zombie() {
        let running = ProcRoot::new("exit-census-running");
        running
            .entry(100, 'S', 1, 100, 10)
            .entry(102, 'S', 100, 100, 12);
        assert!(exit_group_census_in(running.path(), pid(100), Some(10)).is_empty());

        let reaped = ProcRoot::new("exit-census-reaped");
        reaped.entry(102, 'S', 1, 100, 12);
        assert!(exit_group_census_in(reaped.path(), pid(100), Some(10)).is_empty());
    }

    /// #197: the zombie must also carry the start time recorded for the
    /// child at spawn. A zombie with another one is a different process,
    /// given the pid after a reap this supervisor did not make (a foreign
    /// reaper in the host process), and its group is not the run's; with no
    /// start time recorded, nothing proves which process the zombie is.
    #[test]
    fn the_exit_census_trusts_no_one_unless_the_zombie_has_the_childs_start_time() {
        let root = ProcRoot::new("exit-census-start-time");
        root.entry(100, 'Z', 1, 100, 10).entry(102, 'S', 1, 100, 12);

        assert_eq!(
            exit_group_census_in(root.path(), pid(100), Some(10)),
            vec![identity(102, 12)]
        );
        assert!(exit_group_census_in(root.path(), pid(100), Some(99)).is_empty());
        assert!(exit_group_census_in(root.path(), pid(100), None).is_empty());
    }

    #[test]
    fn leftovers_of_a_clean_exit_prove_nothing_is_left() {
        let root = ProcRoot::new("leftovers-clean");
        root.entry(200, 'S', 1, 200, 20);
        let found =
            Census::Snapshot(vec![identity(101, 11)]).leftovers_in(root.path(), pid(100), &[]);

        assert_eq!(found.unproven, None);
        assert!(found.escaped.is_empty() && found.members.is_empty());
    }

    /// A group may be signalled after the child's reap only while a
    /// recorded member is still in it with its recorded start time.
    #[test]
    fn a_group_is_still_the_original_only_while_a_recorded_member_is_in_it() {
        let root = ProcRoot::new("member");
        let members = [identity(102, 12)];

        root.entry(102, 'S', 1, 100, 12);
        assert!(member_still_in_group_in(root.path(), pid(100), &members));

        root.entry(102, 'S', 1, 102, 12); // left the group
        assert!(!member_still_in_group_in(root.path(), pid(100), &members));

        root.entry(102, 'S', 1, 100, 99); // recycled pid
        assert!(!member_still_in_group_in(root.path(), pid(100), &members));

        root.entry(102, 'Z', 1, 100, 12); // terminated
        assert!(!member_still_in_group_in(root.path(), pid(100), &members));

        let gone = ProcRoot::new("member-gone");
        assert!(!member_still_in_group_in(gone.path(), pid(100), &members));
    }

    #[test]
    fn parse_comm_keeps_spaces_and_parens_inside_the_name() {
        assert_eq!(
            parse_comm("77 (cmd) with ) parens) R 1 55 55"),
            Some("cmd) with ) parens".to_string())
        );
    }

    /// Kills and reaps a real child when dropped, even on a failed assert.
    struct Reaped(std::process::Child);

    impl Drop for Reaped {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// The `(pid, starttime)` of a live child, read from the real `/proc`.
    fn live_identity(child: &std::process::Child) -> Identity {
        let raw = i32::try_from(child.id()).expect("a pid fits in an i32");
        let stat = read_stat(Path::new("/proc"), pid(raw))
            .expect("the child's stat must be readable")
            .expect("the child must be running");
        identity(raw, stat.starttime)
    }

    /// #321: a recorded descendant that cannot be signalled must not stop
    /// the sweep from terminating the others. The unsignallable one sorts
    /// first, as a root-owned process after `sudo` could; the other ignores
    /// `SIGTERM`, so only the `SIGKILL` round can end it.
    #[test]
    fn a_failed_signal_never_stops_the_sweep_from_killing_the_other_survivors() {
        let mut unsignallable = Reaped(
            std::process::Command::new("sleep")
                .arg("30")
                .spawn()
                .expect("spawning sleep must succeed"),
        );
        let mut stubborn = Reaped(
            std::process::Command::new("/bin/sh")
                .args(["-c", "trap '' TERM; while :; do sleep 0.05; done"])
                .spawn()
                .expect("spawning sh must succeed"),
        );
        let first = live_identity(&unsignallable.0);
        let second = live_identity(&stubborn.0);
        // Let the shell install its trap before the sweep's first signal.
        std::thread::sleep(std::time::Duration::from_millis(200));

        let mut seen = Vec::new();
        let outcome = sweep_with(
            Path::new("/proc"),
            &[first, second],
            &mut |target, signal| {
                seen.push((target, signal));
                if target == first.pid {
                    Err(nix::errno::Errno::EPERM)
                } else {
                    nix::sys::signal::kill(target, signal)
                }
            },
        );

        assert_eq!(
            outcome,
            Err(Unproven::SignalFailed(nix::errno::Errno::EPERM)),
            "the failure must be reported at the end"
        );
        assert!(
            survivors_in(Path::new("/proc"), &[second])
                .expect("the stubborn child's stat must be readable")
                .is_empty(),
            "the SIGKILL round must have ended the process that ignores SIGTERM"
        );
        assert!(
            seen.contains(&(second.pid, nix::sys::signal::Signal::SIGKILL)),
            "signals sent: {seen:?}"
        );
        // Both are reaped by their guards; the unsignallable one never got
        // a real signal from the sweep.
        assert!(
            survivors_in(Path::new("/proc"), &[first])
                .expect("the first child's stat must be readable")
                .contains(&first)
        );
        let _ = (&mut unsignallable, &mut stubborn);
    }

    /// S18: each identity is re-read right before its own `SIGKILL`: one
    /// that ended, or whose pid a new process took, between two sends is
    /// not signalled.
    #[test]
    fn each_identity_is_reread_right_before_its_own_signal() {
        let root = ProcRoot::new("reread");
        root.entry(41, 'S', 1, 41, 9).entry(42, 'S', 1, 42, 10);
        let mut sent = vec![];
        let _ = super::kill_recorded_with(
            root.path(),
            &[identity(41, 9), identity(42, 10)],
            &mut |process, _| {
                sent.push(process);
                root.entry(41, 'Z', 1, 41, 9).entry(42, 'S', 1, 42, 11);
                Ok(())
            },
        );
        assert_eq!(sent, [pid(41)]);
    }

    /// S18: an identity that cannot be read is skipped alone; the others
    /// are still signalled.
    #[test]
    fn an_unreadable_identity_is_skipped_alone() {
        let root = ProcRoot::new("unreadable-peer");
        root.entry(41, 'S', 1, 41, 9).unreadable_entry(42);
        let mut sent = vec![];
        let _ = super::kill_recorded_with(
            root.path(),
            &[identity(42, 10), identity(41, 9)],
            &mut |process, _| {
                sent.push(process);
                Ok(())
            },
        );
        assert_eq!(sent, [pid(41)]);
    }

    /// Each identity is judged and signalled alone: an unreadable one, a
    /// zombie, a replaced pid and one that answers `ESRCH` are each skipped
    /// without stopping the others, and only the signals delivered count.
    #[test]
    fn each_identity_is_judged_and_signalled_alone() {
        let root = ProcRoot::new("mixed-batch");
        root.entry(41, 'S', 1, 41, 9)
            .entry(42, 'S', 1, 42, 10)
            .unreadable_entry(40)
            .entry(44, 'Z', 1, 44, 12)
            .entry(45, 'S', 1, 45, 13)
            .entry(46, 'S', 1, 46, 99)
            .entry(47, 'S', 1, 47, 15)
            .entry(48, 'S', 1, 48, 16);
        let mut sent = vec![];
        let recorded: Vec<Identity> = (40..48_u32)
            .map(|p| identity(i32::try_from(p).expect("small"), u64::from(p) - 32))
            .collect();
        let signalled = super::kill_recorded_with(root.path(), &recorded, &mut |process, _| {
            sent.push(process);
            if process == pid(41) {
                root.entry(42, 'S', 1, 42, 100);
                return Err(nix::errno::Errno::ESRCH);
            }
            Ok(())
        });
        assert_eq!((sent, signalled), (vec![pid(41), pid(45), pid(47)], 2));
    }

    /// The verifier's case (L117): a worker proved while its parent lived,
    /// reparented and detached when that parent ends, then one walk fails
    /// (an unrelated process unreadable, or its name not UTF-8) and a good
    /// walk follows. The census's verdict turns unproven, as before, and the
    /// worker stays known, so the shutdown signals it and nothing else.
    #[test]
    fn what_a_walk_proved_stays_known_through_a_failed_walk() {
        for unreadable in [false, true] {
            let root = ProcRoot::new(if unreadable {
                "known-unreadable"
            } else {
                "known-name"
            });
            root.entry(21, 'S', 1, 21, 2)
                .entry(22, 'S', 21, 21, 3)
                .entry(23, 'S', 22, 23, 4);
            let mut census = Census::take_in(root.path(), pid(21));
            let mut known = super::Known::default();
            known.add(&census, 4096);
            assert!(known.identities().contains(&identity(23, 4)));
            root.entry(22, 'Z', 21, 21, 3).entry(23, 'S', 1, 23, 4);
            if unreadable {
                root.unreadable_entry(30);
            } else {
                let mut stat = stat_line(30, 'S', 1, 30, 7).into_bytes();
                stat[4] = 0xff;
                root.entry(30, 'S', 1, 30, 7);
                std::fs::write(root.path().join("30/stat"), stat).expect("stat");
            }
            let failed = super::Walk::take_in(root.path());
            known.fold(&failed, pid(21), 4096);
            census = census.refresh(&failed, pid(21), 4096);
            assert!(
                matches!(census, Census::Unavailable(_)),
                "the verdict is unproven"
            );
            if unreadable {
                std::fs::remove_dir(root.path().join("30/stat")).expect("readable again");
            }
            root.entry(30, 'S', 1, 30, 7);
            let good = super::Walk::take_in(root.path());
            known.fold(&good, pid(21), 4096);
            let mut sent = vec![];
            super::kill_recorded_with(root.path(), known.identities(), &mut |process, _| {
                sent.push(process);
                Ok(())
            });
            assert_eq!(sent, [pid(23)], "unreadable {unreadable}");
        }
    }

    /// A good walk drops only what it shows gone, zombie or replaced, and
    /// keeps what it newly sights.
    #[test]
    fn a_good_walk_drops_only_what_it_shows_gone_or_replaced() {
        let root = ProcRoot::new("known-fold");
        root.entry(21, 'S', 1, 21, 2)
            .entry(22, 'S', 21, 21, 3)
            .entry(23, 'S', 21, 21, 4)
            .entry(24, 'S', 21, 21, 5);
        let mut known = super::Known::default();
        known.fold(&super::Walk::take_in(root.path()), pid(21), 4096);
        root.entry(22, 'Z', 21, 21, 3)
            .entry(23, 'S', 21, 21, 40)
            .entry(25, 'S', 21, 21, 6);
        known.fold(&super::Walk::take_in(root.path()), pid(21), 4096);
        let mut kept = known.identities().to_vec();
        kept.sort_by_key(|identity| identity.pid.as_raw());
        assert_eq!(
            kept,
            [identity(23, 40), identity(24, 5), identity(25, 6)],
            "22 a zombie and the replaced 23 are dropped; 24 stays; the new 23 and 25 are kept"
        );
    }

    /// At the bound, a descendant first proved later is not kept; those
    /// already kept stay.
    #[test]
    fn at_its_bound_what_is_known_stays_and_a_newcomer_is_not_kept() {
        let root = ProcRoot::new("known-bound");
        root.entry(21, 'S', 1, 21, 2).entry(22, 'S', 21, 21, 3);
        let mut known = super::Known::default();
        known.fold(&super::Walk::take_in(root.path()), pid(21), 1);
        root.entry(23, 'S', 21, 21, 4);
        known.fold(&super::Walk::take_in(root.path()), pid(21), 1);
        assert_eq!(known.identities(), [identity(22, 3)]);
    }

    /// Folds a walk of `root` into `census` and `recorded` as the self-exit
    /// reaper's refresh does (`crate::refresh_census`).
    fn refresh_through_the_reaper(
        root: &ProcRoot,
        census: Census,
        bound: usize,
        recorded: &crate::RecordedCensus,
    ) -> Census {
        let walks = crate::SharedWalks::default();
        let now = std::time::Instant::now();
        walks
            .state
            .lock()
            .expect("walks")
            .publish(std::sync::Arc::new(crate::TimedWalk {
                started: now + std::time::Duration::from_secs(60),
                walk: super::Walk::take_in(root.path()),
            }));
        crate::refresh_census(
            census,
            omnifrons_app::ProcessId(21),
            bound,
            &walks,
            &std::sync::atomic::AtomicBool::new(false),
            now,
            recorded,
        )
    }

    /// A census whose verdict is already unproven still lets a good walk
    /// prove descendants: they are kept, and the verdict stays unproven.
    #[test]
    fn a_good_walk_proves_descendants_even_when_the_census_is_unproven() {
        let root = ProcRoot::new("proves-when-unproven");
        root.entry(21, 'S', 1, 21, 2).entry(22, 'S', 21, 22, 3);
        let recorded = crate::RecordedCensus::default();
        let census = refresh_through_the_reaper(
            &root,
            Census::Unavailable(Unproven::EntryUnreadable),
            1,
            &recorded,
        );
        assert!(matches!(census, Census::Unavailable(_)));
        assert_eq!(
            recorded.known.lock().expect("known").identities(),
            [identity(22, 3)]
        );
    }

    /// A descendant a good walk shows gone frees its place under the bound
    /// for one the same walk sights.
    #[test]
    fn a_descendant_shown_gone_frees_its_place_under_the_bound() {
        let root = ProcRoot::new("frees-place");
        root.entry(21, 'S', 1, 21, 2).entry(22, 'S', 21, 22, 3);
        let mut known = super::Known::default();
        known.fold(&super::Walk::take_in(root.path()), pid(21), 1);
        std::fs::remove_dir_all(root.path().join("22")).expect("22 gone");
        root.entry(23, 'S', 21, 23, 4);
        known.fold(&super::Walk::take_in(root.path()), pid(21), 1);
        assert_eq!(known.identities(), [identity(23, 4)]);
    }

    /// A descendant the walk shows a zombie is dropped from what is known,
    /// and the census the refresh shares does not put it back.
    #[test]
    fn a_zombie_is_not_put_back_among_the_known_by_the_shared_census() {
        let root = ProcRoot::new("zombie-not-back");
        root.entry(21, 'S', 1, 21, 2).entry(22, 'S', 21, 22, 3);
        let recorded = crate::RecordedCensus::default();
        let census = Census::take_in(root.path(), pid(21));
        crate::record_census(&recorded, &census, 1);
        root.entry(22, 'Z', 21, 22, 3);
        let _ = refresh_through_the_reaper(&root, census, 1, &recorded);
        assert!(
            recorded
                .known
                .lock()
                .expect("known")
                .identities()
                .is_empty()
        );
    }
}
