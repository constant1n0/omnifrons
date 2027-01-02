//! The stop of every live run before closing (S18), and what it needs of
//! the shell.

use std::collections::HashSet;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use omnifrons_app::{ProcessId, ProcessTerminalState, SupervisorError};

use super::Live;

/// What the close path needs of the supervised runs.
pub(crate) trait SupervisedRuns: Clone + Send + Sync + 'static {
    /// Shut the launch gate, so no launch can start, then read what is
    /// live: launches in flight before children. Cheap: main thread.
    fn close_gate(&self) -> Live;
    /// Shut the launch gate without reading what is live, so a signal never
    /// waits on the supervisor's tables; by default through
    /// [`Self::close_gate`]. Only signals use it.
    #[cfg(unix)]
    fn shut_gate(&self) {
        let _ = self.close_gate();
    }
    /// Open the launch gate again.
    fn open_gate(&self);
    /// The children still running, each checked.
    fn running(&self) -> Vec<ProcessId>;
    /// The supervisor's own stop of `id` within `deadline`. Blocks.
    fn stop(
        &self,
        id: ProcessId,
        deadline: Duration,
    ) -> Result<ProcessTerminalState, SupervisorError>;
    /// How many launches are in flight.
    fn launching(&self) -> usize;
    /// Wait up to `timeout` for every run's log to end; whether they all did.
    fn wait_logged(&self, timeout: Duration) -> bool;
    /// The supervisor's explicit shutdown.
    fn shut_down(&self);
}

/// Stop every live run, as a user's Stop does, within `budget`; whether
/// every end was confirmed and written to its log.
///
/// Every child running is stopped at once, each on its own thread through
/// the supervisor's stop with the panel's deadline ([`USER_STOP_DEADLINE`]).
/// A stop that fails, is `orphan-risk/uncertain` or does not answer makes
/// the end not confirmed, and the rest goes on: launches in flight are
/// waited for and the children they start are stopped too, then the logs
/// are awaited, then it looks once more and stops any child found, all
/// within the budget. A budget spent is an end not confirmed.
pub(crate) fn stop_all<S: SupervisedRuns>(runs: &S, budget: Duration) -> bool {
    let started = Instant::now();
    let left = || budget.saturating_sub(started.elapsed());
    let mut confirmed = true;
    let mut failed: HashSet<ProcessId> = HashSet::new();
    let live = |failed: &HashSet<ProcessId>| -> Vec<ProcessId> {
        runs.running()
            .into_iter()
            .filter(|id| !failed.contains(id))
            .collect()
    };
    loop {
        let ids = live(&failed);
        let (sender, answers) = mpsc::channel();
        for id in &ids {
            let (runs, sender, id) = (runs.clone(), sender.clone(), *id);
            let spawned = std::thread::Builder::new()
                .name("omnifrons-close-stop".to_string())
                .spawn(move || {
                    let _ = sender.send((id, runs.stop(id, USER_STOP_DEADLINE)));
                });
            if spawned.is_err() {
                tracing::warn!(
                    pid = id.0,
                    result = "not-started",
                    "an agent could not be stopped"
                );
                failed.insert(id);
                confirmed = false;
            }
        }
        drop(sender);
        loop {
            match answers.recv_timeout(left()) {
                Ok((_, Ok(ProcessTerminalState::Exited { .. } | ProcessTerminalState::Killed))) => {
                }
                Ok((id, result)) => {
                    tracing::warn!(
                        pid = id.0,
                        result = failure_kind(&result),
                        "an agent could not be stopped"
                    );
                    failed.insert(id);
                    confirmed = false;
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    tracing::warn!(
                        budget = ?budget,
                        result = "timeout",
                        "the stop of the agents did not answer in time"
                    );
                    return false;
                }
            }
        }
        if runs.launching() == 0 && live(&failed).is_empty() {
            // A log of a child whose stop failed never ends: not awaited.
            if confirmed && !runs.wait_logged(left()) {
                confirmed = false;
            }
            if runs.launching() == 0 && live(&failed).is_empty() {
                return confirmed;
            }
        }
        if left().is_zero() {
            return false;
        }
        std::thread::sleep(LAUNCH_POLL.min(left()));
    }
}

/// The kind of a stop's result that is not a confirmed end, for the log:
/// never a path, a prompt or output.
const fn failure_kind(result: &Result<ProcessTerminalState, SupervisorError>) -> &'static str {
    match result {
        Ok(ProcessTerminalState::OrphanRiskUncertain) => "orphan-risk/uncertain",
        Ok(ProcessTerminalState::Exited { .. } | ProcessTerminalState::Killed) => "ended",
        Err(SupervisorError::UnknownProcess) => "unknown-process",
        Err(_) => "error",
    }
}

/// Close the launch gate, stop every live run as a user's Stop does for at
/// most `budget`, then shut the supervisor down for what is left: the end
/// of an exit that cannot ask (a signal, the runtime's own exit) and of
/// every exit after a close.
pub(crate) fn end_runs<S: SupervisedRuns>(runs: &S, budget: Duration) {
    runs.close_gate();
    stop_all(runs, budget);
    runs.shut_down();
}

/// A user's Stop: the agent panel's `STOP_DEADLINE_MS`.
pub(super) const USER_STOP_DEADLINE: Duration = Duration::from_secs(2);

/// The most a "Stop and close" takes before its end counts as not
/// confirmed: a stop waits up to 5 s for a settle already under way, then
/// its deadline, then about 1.1 s to kill and sweep (`ORPHAN_STOP_TIMEOUT`
/// in `ipc::commands` has the breakdown); the rest is for a launch in flight
/// and the logs.
pub(super) const STOP_ALL_BUDGET: Duration = Duration::from_secs(15);

/// How long an exit that cannot ask stops the live runs before the
/// shutdown ends what is left.
pub(super) const EXIT_STOP_BUDGET: Duration = Duration::from_secs(5);

/// How often a stop looks again while a launch is in flight.
const LAUNCH_POLL: Duration = Duration::from_millis(50);

#[cfg(test)]
mod tests {
    use super::stop_all;
    use crate::close_guard::SupervisedRuns as _;
    use crate::close_guard::test_support::{BUDGET, Fake, KILLED, logged, logged_where};
    use omnifrons_app::{ProcessId, ProcessTerminalState};
    use std::time::{Duration, Instant};

    /// Confirmed only when every stop answered a confirmed end, nothing is
    /// left running, and the logs were awaited after the stops and ended.
    #[test]
    fn stop_all_confirms_only_a_clean_end_written_to_the_logs() {
        let clean = Fake::with_runs(&[
            (1, Some(ProcessTerminalState::Exited { code: Some(0) })),
            (2, KILLED),
        ]);
        assert!(stop_all(&clean, BUDGET));
        let calls = clean.calls();
        assert_eq!(calls.last().map(String::as_str), Some("logs"), "{calls:?}");
        assert_eq!(calls.len(), 3, "both stopped, then the logs: {calls:?}");

        let uncertain = Fake::with_runs(&[(1, Some(ProcessTerminalState::OrphanRiskUncertain))]);
        assert!(!stop_all(&uncertain, BUDGET), "uncertain");
        let unlogged = Fake::with_runs(&[(1, KILLED)]);
        unlogged.state().logs_end = false;
        assert!(!stop_all(&unlogged, BUDGET), "log not ended");
    }

    /// A stop that fails keeps the end unconfirmed and the rest goes on: a
    /// launch in flight is still waited for and its child stopped.
    #[test]
    fn a_failed_stop_still_stops_the_child_of_a_launch_in_flight() {
        let runs = Fake::with_runs(&[(1, None)]);
        runs.state().landing.push((2, 7, KILLED));
        assert!(!stop_all(&runs, BUDGET), "the failed stop is kept");
        assert!(
            runs.calls().contains(&"stop 7".to_string()),
            "{:?}",
            runs.calls()
        );
        assert_eq!(
            runs.running(),
            vec![ProcessId(1)],
            "only the failed one is left"
        );
    }

    /// A child that appears while the logs drain is found by the look after
    /// them, and stopped.
    #[test]
    fn a_child_that_appears_while_the_logs_drain_is_stopped() {
        let runs = Fake::with_runs(&[(1, KILLED)]);
        runs.state().on_logs = Some((9, KILLED));
        assert!(stop_all(&runs, BUDGET));
        assert!(
            runs.calls().contains(&"stop 9".to_string()),
            "{:?}",
            runs.calls()
        );
        assert!(runs.running().is_empty());
    }

    /// A stop that does not answer within the budget is an end not
    /// confirmed, reported within the budget.
    #[test]
    fn stop_all_is_bounded() {
        let runs = Fake::with_runs(&[(1, KILLED)]);
        runs.state().stop_hangs = true;
        let started = Instant::now();
        assert!(!stop_all(&runs, Duration::from_millis(300)));
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "{:?}",
            started.elapsed()
        );
    }

    /// The budgets the docs state: 15 s for "Stop and close", 5 s for an
    /// exit that cannot ask, the panel's 2 s for each stop.
    #[test]
    fn the_stop_budgets_are_the_stated_ones() {
        assert_eq!(super::STOP_ALL_BUDGET, Duration::from_secs(15));
        assert_eq!(super::EXIT_STOP_BUDGET, Duration::from_secs(5));
        assert_eq!(super::USER_STOP_DEADLINE, Duration::from_secs(2));
    }

    /// An exit's end closes the gate, stops the runs, then shuts down.
    #[test]
    fn an_exits_end_stops_the_runs_then_shuts_down() {
        let runs = Fake::with_runs(&[(1, KILLED)]);
        super::end_runs(&runs, BUDGET);
        assert_eq!(runs.calls(), ["gate shut", "stop 1", "logs", "shutdown"]);
    }

    /// Each child that could not be stopped is logged with its id and the
    /// kind of result, and a stop that did not answer in time as a timeout.
    #[test]
    fn each_child_that_could_not_be_stopped_is_logged() {
        let lines = logged_where(
            || {
                let runs = Fake::with_runs(&[
                    (41, None),
                    (42, Some(ProcessTerminalState::OrphanRiskUncertain)),
                ]);
                stop_all(&runs, BUDGET);
            },
            |lines| lines.contains("pid=41") && lines.contains("pid=42"),
        );
        assert!(
            lines.contains("pid=41") && lines.contains("unknown-process"),
            "{lines}"
        );
        assert!(
            lines.contains("pid=42") && lines.contains("orphan-risk/uncertain"),
            "{lines}"
        );
        let lines = logged(|| {
            let hanging = Fake::with_runs(&[(43, KILLED)]);
            hanging.state().stop_hangs = true;
            stop_all(&hanging, Duration::from_millis(200));
        });
        assert!(lines.contains("timeout"), "{lines}");
    }
}
