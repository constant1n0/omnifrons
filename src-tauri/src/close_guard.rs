//! Closing Omnifrons while a supervised run is live (S18).
//!
//! Tauri ends the process with `std::process::exit` and drops no managed
//! state, so the supervisor's `Drop` never runs and, on Linux and macOS, a
//! supervised child would go on after the app is gone. This module decides
//! what a close does ([`Decision`], pure and tested), shuts the launch gate
//! while it decides, asks through one native dialog, and makes every exit
//! end with the runs stopped and the supervisor shut down. Beside it:
//! [`stop`] (the stop of every live run, and what it needs of the shell),
//! [`dialog`] (the native dialog and whether it still exists) and
//! [`signals`] (SIGTERM, SIGHUP and SIGINT on Unix).
//!
//! It names no other module of this crate: what it needs of the shell is
//! the [`SupervisedRuns`] trait, and of the screen the [`Presenter`] trait.

mod dialog;
#[cfg(unix)]
mod signals;
mod stop;
#[cfg(test)]
mod test_support;

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

pub(crate) use dialog::{NativeDialogs, Presenter, Unanswered};
use stop::{EXIT_STOP_BUDGET, STOP_ALL_BUDGET};
pub(crate) use stop::{SupervisedRuns, stop_all};
use tauri::{AppHandle, Manager as _, RunEvent, Runtime, WindowEvent};

/// The label of the application's window: only its close request, and the
/// application's own exit request, decide a close.
pub(crate) const MAIN_WINDOW: &str = "main";

/// What is live when a close is decided, read under the shut launch gate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) struct Live {
    /// Children the supervisor tracks as running.
    pub running: usize,
    /// Launches in flight, which may not have a child yet.
    pub starting: usize,
}

impl Live {
    const fn any(self) -> bool {
        self.running + self.starting > 0
    }
}

/// Where a close request comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Source {
    /// The application window's close request: it can be held.
    MainWindow,
    /// Another window's close request: it decides nothing.
    OtherWindow,
    /// An exit request; `can_ask` is false for the runtime's own exit after
    /// its last window is gone, which cannot be held.
    Exit { can_ask: bool },
}

impl Source {
    /// The source of the application's exit request with `code`: the
    /// runtime's own exit after its last window is gone carries none and
    /// cannot be held; a programmatic exit carries one and can ask.
    pub(crate) const fn exit(code: Option<i32>) -> Self {
        Self::Exit {
            can_ask: code.is_some(),
        }
    }
}

/// Where a close stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Phase {
    /// Nothing under way.
    #[default]
    Open,
    /// The first dialog is open.
    Asking,
    /// The runs are being stopped.
    Stopping,
    /// The second dialog is open: the end was not confirmed.
    AskingUnconfirmed,
    /// A close was let through; back to `Open` if it does not end the app.
    Closing,
    /// A signal is ending the app: the shutdown runs, then the exit.
    #[cfg(unix)]
    Signalled,
}

/// What the shell does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    /// Let the window close or the app exit; after an answer, exit.
    Close,
    /// Keep the app open and show the first dialog.
    Ask(Live),
    /// Keep the app open and do nothing: a dialog or a stop is under way.
    Ignore,
    /// Stop every live run off the main thread.
    Stop,
    /// Keep the app open and show the second dialog.
    AskUnconfirmed(Live),
    /// Back to the app; the launch gate opens again.
    Stay,
    /// A signal: stop and shut down without asking, then exit with the
    /// signal's status.
    #[cfg(unix)]
    ShutDown,
    /// A second interrupt while the first signal's stop runs: shut down
    /// without waiting for that stop, then exit.
    #[cfg(unix)]
    ShutDownNow,
}

/// The close decision: given what is live and the state of the dialog,
/// close, ask, ignore a second request, stop then close, or ask again when
/// the end was not confirmed. The launch gate is shut for every request
/// that counts and opens again on every [`Step::Stay`].
#[derive(Debug, Default)]
pub(crate) struct Decision {
    phase: Phase,
    /// What the first dialog named.
    asked: Live,
    /// The identity of the dialog that should be on screen: it changes
    /// every time a dialog opens, so only the current one may answer.
    dialog: u64,
}

impl Decision {
    /// A close or exit was requested from `source` with `live` live.
    pub(crate) fn request(&mut self, live: Live, source: Source) -> Step {
        let can_ask = match source {
            Source::OtherWindow => return Step::Close,
            Source::MainWindow => true,
            Source::Exit { can_ask } => can_ask,
        };
        match self.phase {
            #[cfg(unix)]
            Phase::Signalled => Step::Ignore,
            Phase::Closing => Step::Close,
            _ if !can_ask => {
                self.phase = Phase::Closing;
                Step::Close
            }
            Phase::Open if !live.any() => {
                self.phase = Phase::Closing;
                Step::Close
            }
            Phase::Open => {
                self.phase = Phase::Asking;
                self.asked = live;
                self.dialog += 1;
                Step::Ask(live)
            }
            Phase::Asking | Phase::Stopping | Phase::AskingUnconfirmed => Step::Ignore,
        }
    }

    /// A close that was let through did not end the application (another
    /// window is still open): nothing is latched, the gate opens again.
    pub(crate) fn not_ended(&mut self) -> Step {
        if self.phase == Phase::Closing {
            self.phase = Phase::Open;
            Step::Stay
        } else {
            Step::Ignore
        }
    }

    /// The first dialog answered: `stop` for "Stop and close".
    pub(crate) fn answered(&mut self, stop: bool) -> Step {
        match (self.phase, stop) {
            (Phase::Asking, true) => {
                self.phase = Phase::Stopping;
                Step::Stop
            }
            (Phase::Asking, false) => {
                self.phase = Phase::Open;
                Step::Stay
            }
            _ => Step::Ignore,
        }
    }

    /// The stop ended; `confirmed` when every run's end was confirmed.
    pub(crate) fn stopped(&mut self, confirmed: bool) -> Step {
        match (self.phase, confirmed) {
            (Phase::Stopping, true) => {
                self.phase = Phase::Closing;
                Step::Close
            }
            (Phase::Stopping, false) => {
                self.phase = Phase::AskingUnconfirmed;
                self.dialog += 1;
                Step::AskUnconfirmed(self.asked)
            }
            _ => Step::Ignore,
        }
    }

    /// The second dialog answered: `close` for "Close anyway".
    pub(crate) fn answered_unconfirmed(&mut self, close: bool) -> Step {
        match (self.phase, close) {
            (Phase::AskingUnconfirmed, true) => {
                self.phase = Phase::Closing;
                Step::Close
            }
            (Phase::AskingUnconfirmed, false) => {
                self.phase = Phase::Open;
                Step::Stay
            }
            _ => Step::Ignore,
        }
    }

    /// A handled signal arrived: it wins over whatever is under way, a
    /// dialog or a stop. Once its shutdown runs, only a second interrupt
    /// (`interrupt`) cuts the stop short; any other signal is ignored, since the
    /// shutdown is bounded and the end of a session often sends several.
    #[cfg(unix)]
    pub(crate) fn signalled(&mut self, interrupt: bool) -> Step {
        if self.phase != Phase::Signalled {
            self.phase = Phase::Signalled;
            Step::ShutDown
        } else if interrupt {
            Step::ShutDownNow
        } else {
            Step::Ignore
        }
    }

    /// An open dialog will never answer: it failed to show, its callback
    /// was dropped unanswered, or it was destroyed. The next close is a new
    /// request, since a window that can never be closed is worse than a
    /// close that asks again.
    pub(crate) fn unanswered(&mut self) -> Step {
        if matches!(self.phase, Phase::Asking | Phase::AskingUnconfirmed) {
            self.phase = Phase::Open;
            Step::Stay
        } else {
            Step::Ignore
        }
    }

    /// The identity and the text of the dialog that should be on screen,
    /// if one should.
    pub(crate) fn open_dialog(&self) -> Option<(u64, DialogText)> {
        match self.phase {
            Phase::Asking => Some((self.dialog, ask_text(self.asked))),
            Phase::AskingUnconfirmed => Some((self.dialog, unconfirmed_text(self.asked))),
            _ => None,
        }
    }

    /// `step` for an answer, or the end without one, of the dialog `id`:
    /// only while it is the dialog that should be on screen. The late
    /// callback of a dialog judged lost, or of one another dialog replaced,
    /// changes nothing.
    pub(crate) fn for_dialog(&mut self, id: u64, step: impl FnOnce(&mut Self) -> Step) -> Step {
        if self.open_dialog().is_some_and(|(open, _)| open == id) {
            step(self)
        } else {
            Step::Ignore
        }
    }

    /// Whether a request from `source` needs what is live read: only when
    /// no close is under way, or for an exit that cannot ask (which still
    /// shuts the gate).
    const fn reads_live(&self, source: Source) -> bool {
        match source {
            Source::OtherWindow => false,
            Source::MainWindow => matches!(self.phase, Phase::Open),
            Source::Exit { can_ask } => !can_ask || matches!(self.phase, Phase::Open),
        }
    }
}

/// The text of one dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DialogText {
    pub title: String,
    pub message: String,
    /// The button that goes on: stop, or close anyway.
    pub confirm: &'static str,
    /// The button that goes back.
    pub back: &'static str,
}

/// How many agents a dialog names, and whether they are only starting:
/// running children when there are any, else launches in flight.
const fn named(live: Live) -> (usize, bool) {
    if live.running > 0 {
        (live.running, false)
    } else {
        (live.starting, true)
    }
}

/// The first dialog, for what is `live`.
pub(crate) fn ask_text(live: Live) -> DialogText {
    let (title, message) = match named(live) {
        (1, false) => (
            "An agent is running".to_string(),
            "An agent is still running in Omnifrons.\n\n\
             Stop and close: stops the agent, then closes Omnifrons.\n\
             Go back: keeps Omnifrons open and the agent running."
                .to_string(),
        ),
        (n, false) => (
            format!("{n} agents are running"),
            format!(
                "{n} agents are still running in Omnifrons.\n\n\
                 Stop and close: stops all {n} agents, then closes Omnifrons.\n\
                 Go back: keeps Omnifrons open and the agents running."
            ),
        ),
        (1, true) => (
            "An agent is starting".to_string(),
            "An agent is starting in Omnifrons.\n\n\
             Stop and close: stops the agent, then closes Omnifrons.\n\
             Go back: keeps Omnifrons open and lets the agent start."
                .to_string(),
        ),
        (n, true) => (
            format!("{n} agents are starting"),
            format!(
                "{n} agents are starting in Omnifrons.\n\n\
                 Stop and close: stops all {n} agents, then closes Omnifrons.\n\
                 Go back: keeps Omnifrons open and lets the agents start."
            ),
        ),
    };
    DialogText {
        title,
        message,
        confirm: "Stop and close",
        back: "Go back",
    }
}

/// The second dialog, for what the first one named.
pub(crate) fn unconfirmed_text(live: Live) -> DialogText {
    let (title, lead) = match named(live).0 {
        1 => (
            "The agent may still be running".to_string(),
            "Omnifrons could not confirm that the agent stopped. \
             It may go on running after Omnifrons closes."
                .to_string(),
        ),
        n => (
            "Agents may still be running".to_string(),
            format!(
                "Omnifrons could not confirm that all {n} agents stopped. \
                 Some may go on running after Omnifrons closes."
            ),
        ),
    };
    DialogText {
        title,
        message: format!(
            "{lead}\n\nClose anyway: closes Omnifrons now.\nGo back: keeps Omnifrons open."
        ),
        confirm: "Close anyway",
        back: "Go back",
    }
}

/// The decision shared by the run-event callback, the dialog callbacks,
/// the stop thread and the signal watcher.
pub(crate) struct CloseGuard<R: Runtime> {
    decision: Arc<Mutex<Decision>>,
    presenter: Arc<dyn Presenter<R>>,
}

impl<R: Runtime> Clone for CloseGuard<R> {
    fn clone(&self) -> Self {
        Self {
            decision: Arc::clone(&self.decision),
            presenter: Arc::clone(&self.presenter),
        }
    }
}

impl<R: Runtime> CloseGuard<R> {
    /// The guard with the native dialog ([`NativeDialogs`]).
    pub(crate) fn native() -> Self {
        Self::with_presenter(Arc::new(NativeDialogs::default()))
    }

    /// The guard over `presenter`.
    pub(crate) fn with_presenter(presenter: Arc<dyn Presenter<R>>) -> Self {
        Self {
            decision: Arc::default(),
            presenter,
        }
    }

    /// Apply `step` to the decision, as a panicking holder left it: every
    /// transition leaves a whole phase.
    fn decide(&self, step: impl FnOnce(&mut Decision) -> Step) -> Step {
        step(&mut self.decision.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Apply `step` and, when it goes back, open the launch gate, in one
    /// step under the decision lock, so no request can shut the gate in
    /// between and find it opened behind its decision.
    ///
    /// Lock order: the decision, then the run tracker (the gate), then the
    /// supervisor's tables (`live_count`); nothing takes them the other
    /// way, and neither GTK nor the dialog is called with the decision
    /// held ([`Self::free_a_lost_dialog`], [`Self::ask`]).
    fn settle<S: SupervisedRuns>(
        &self,
        runs: Option<&S>,
        step: impl FnOnce(&mut Decision) -> Step,
    ) -> Step {
        let mut decision = self.decision.lock().unwrap_or_else(PoisonError::into_inner);
        let step = step(&mut decision);
        if step == Step::Stay
            && let Some(runs) = runs
        {
            runs.open_gate();
        }
        step
    }

    /// The answer `yes` of the dialog `id`, through `answer`, only while `id`
    /// is the dialog that should be on screen ([`Decision::for_dialog`]),
    /// settled with the gate ([`Self::settle`]): a late answer of a dialog
    /// judged lost or replaced changes nothing.
    fn answer_for<S: SupervisedRuns>(
        &self,
        id: u64,
        yes: bool,
        runs: Option<&S>,
        answer: fn(&mut Decision, bool) -> Step,
    ) -> Step {
        self.settle(runs, |decision| {
            decision.for_dialog(id, |decision| answer(decision, yes))
        })
    }

    /// A close request from `source`: for one that counts, the gate is shut
    /// and what is live read under it, and the decision taken, in one step
    /// under the decision lock ([`Self::settle`] has the lock order). What
    /// is live is read only when no close is under way (or for an exit that
    /// cannot ask), so a request during a shutdown never waits for the
    /// supervisor's tables.
    fn request<S: SupervisedRuns>(&self, source: Source, runs: Option<&S>) -> Step {
        let mut decision = self.decision.lock().unwrap_or_else(PoisonError::into_inner);
        let live = match runs {
            Some(runs) if decision.reads_live(source) => runs.close_gate(),
            _ => Live::default(),
        };
        decision.request(live, source)
    }

    /// The run-event callback. The main window's close request and a
    /// programmatic exit go through [`Decision::request`]; another window's
    /// close decides nothing; the runtime's own exit after its last window
    /// is gone cannot be held; a close let through that leaves another
    /// window open goes back to idle; [`RunEvent::Exit`], which every way
    /// out through the event loop reaches, shuts the supervisor down.
    /// `runs` is `None` before the app's setup managed the supervisor.
    pub(crate) fn on_run_event<S: SupervisedRuns>(
        &self,
        app: &AppHandle<R>,
        event: &RunEvent,
        runs: impl FnOnce() -> Option<S>,
    ) {
        match event {
            RunEvent::WindowEvent {
                label,
                event: WindowEvent::CloseRequested { api, .. },
                ..
            } => {
                // Another window's close decides nothing (`Source::OtherWindow`).
                let source = if label == MAIN_WINDOW {
                    Source::MainWindow
                } else {
                    Source::OtherWindow
                };
                let runs = runs();
                if source == Source::MainWindow {
                    self.free_a_lost_dialog(app, runs.as_ref());
                }
                let step = self.request(source, runs.as_ref());
                if step != Step::Close {
                    api.prevent_close();
                }
                self.follow(app, step, runs);
            }
            RunEvent::WindowEvent {
                label,
                event: WindowEvent::Destroyed,
                ..
            } if label == MAIN_WINDOW && !app.webview_windows().is_empty() => {
                self.settle(runs().as_ref(), Decision::not_ended);
            }
            RunEvent::ExitRequested { code, api, .. } => {
                let runs = runs();
                self.free_a_lost_dialog(app, runs.as_ref());
                let step = self.request(Source::exit(*code), runs.as_ref());
                if step != Step::Close {
                    api.prevent_exit();
                }
                self.follow(app, step, runs);
            }
            RunEvent::Exit => {
                if let Some(runs) = runs() {
                    end_before_exit(runs);
                }
            }
            _ => {}
        }
    }

    /// A dialog that should be open but is gone (destroyed without an
    /// answer) frees the close, so this request is a new one.
    /// The decision lock is not held while GTK is asked; the dialog is
    /// freed only if it is still the one that should be on screen.
    fn free_a_lost_dialog<S: SupervisedRuns>(&self, app: &AppHandle<R>, runs: Option<&S>) {
        let open = self
            .decision
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .open_dialog();
        if let Some((id, text)) = open
            && !self.presenter.present(app, &text)
        {
            tracing::warn!("the close dialog is gone without an answer; this close asks again");
            self.settle(runs, |decision| {
                decision.for_dialog(id, Decision::unanswered)
            });
        }
    }

    /// Carry out `step`. `Close` here lets a request through; after an
    /// answer it exits ([`Self::after_answer`]).
    fn follow<S: SupervisedRuns>(&self, app: &AppHandle<R>, step: Step, runs: Option<S>) {
        match step {
            Step::Ask(live) => self.ask(app, &ask_text(live), runs, Decision::answered),
            Step::AskUnconfirmed(live) => {
                self.ask(
                    app,
                    &unconfirmed_text(live),
                    runs,
                    answered_unconfirmed_logged,
                );
            }
            Step::Stop => self.stop(app, runs),
            // `Stay` opened the gate where it was decided (`Self::settle`).
            Step::Close | Step::Stay | Step::Ignore => {}
            #[cfg(unix)]
            Step::ShutDown | Step::ShutDownNow => {}
        }
    }

    /// Show `text`; its answer goes through `answer`. A dialog that never
    /// answers frees the close ([`Unanswered`]).
    fn ask<S: SupervisedRuns>(
        &self,
        app: &AppHandle<R>,
        text: &DialogText,
        runs: Option<S>,
        answer: fn(&mut Decision, bool) -> Step,
    ) {
        // This dialog's identity: only it may answer, or end unanswered.
        let Some((id, _)) = self
            .decision
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .open_dialog()
        else {
            return;
        };
        let lost = {
            let (guard, runs) = (self.clone(), runs.clone());
            Unanswered::new(move || {
                tracing::warn!("a close dialog ended without an answer; the next close asks again");
                guard.settle(runs.as_ref(), |decision| {
                    decision.for_dialog(id, Decision::unanswered)
                });
            })
        };
        let (guard, handle) = (self.clone(), app.clone());
        self.presenter.show(
            app,
            text,
            Box::new(move |yes| {
                lost.answered();
                let step = guard.answer_for(id, yes, runs.as_ref(), answer);
                guard.after_answer(&handle, step, runs);
            }),
        );
    }

    /// Carry out the step an answer or a stop led to: `Close` exits the
    /// app, whose `ExitRequested` then passes ([`Phase::Closing`]) and
    /// whose `Exit` shuts the supervisor down.
    fn after_answer<S: SupervisedRuns>(&self, app: &AppHandle<R>, step: Step, runs: Option<S>) {
        if step == Step::Close {
            app.exit(0);
        } else {
            self.follow(app, step, runs);
        }
    }

    /// [`stop_all`] on its own thread, never the main one; its answer goes
    /// through [`Decision::stopped`].
    fn stop<S: SupervisedRuns>(&self, app: &AppHandle<R>, runs: Option<S>) {
        let (guard, handle, kept) = (self.clone(), app.clone(), runs.clone());
        let spawned = std::thread::Builder::new()
            .name("omnifrons-close".to_string())
            .spawn(move || {
                let confirmed = runs
                    .as_ref()
                    .is_none_or(|runs| stop_all(runs, STOP_ALL_BUDGET));
                let step = guard.decide(|decision| decision.stopped(confirmed));
                guard.after_answer(&handle, step, runs);
            });
        if spawned.is_err() {
            tracing::error!("could not start stopping the live runs before closing");
            let step = self.decide(|decision| decision.stopped(false));
            self.after_answer(app, step, kept);
        }
    }
}

/// The second dialog's answer, logged: the end of the agents was not
/// confirmed, so what the user chose is kept in the device log.
fn answered_unconfirmed_logged(decision: &mut Decision, close: bool) -> Step {
    tracing::warn!(
        answer = if close { "close anyway" } else { "go back" },
        "the end of the agents could not be confirmed"
    );
    decision.answered_unconfirmed(close)
}

/// The most the event loop waits at its exit for [`end_before_exit`]: the
/// stop's 5 s, then the supervisor's shutdown (at most 2 s, plus 200 ms per
/// running child, plus 1 s), with margin.
const EXIT_WAIT: Duration = Duration::from_secs(12);

/// At the runtime's exit: stop the live runs as a user's Stop does, for at
/// most [`EXIT_STOP_BUDGET`], then shut the supervisor down, on a thread of
/// its own; the event loop waits for it at most [`EXIT_WAIT`] and then lets
/// the process end.
fn end_before_exit<S: SupervisedRuns>(runs: S) {
    let (done, ended) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("omnifrons-exit".to_string())
        .spawn(move || {
            stop::end_runs(&runs, EXIT_STOP_BUDGET);
            let _ = done.send(());
        });
    match spawned {
        Ok(_) => {
            if ended.recv_timeout(EXIT_WAIT).is_err() {
                tracing::error!(waited = ?EXIT_WAIT, "the runs were not ended before the exit");
            }
        }
        Err(error) => tracing::error!(%error, "could not end the runs before the exit"),
    }
}

#[cfg(test)]
mod tests {
    //! The decision, the texts and the stop over scripted runs run on every
    //! platform. The guard's run events over Tauri's mock runtime are in
    //! `runtime`, gated off Windows (see there).

    use super::test_support::{Fake, KILLED, running};
    use super::{CloseGuard, Decision, Live, Source, Step, ask_text, unconfirmed_text};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    const MAIN: Source = Source::MainWindow;

    /// No live run: the close goes through, without a dialog.
    #[test]
    fn no_live_run_closes_without_asking() {
        assert_eq!(
            Decision::default().request(Live::default(), MAIN),
            Step::Close
        );
    }

    /// A live run holds the close and asks, with what is live.
    #[test]
    fn a_live_run_asks_with_what_is_live() {
        let live = Live {
            running: 1,
            starting: 1,
        };
        assert_eq!(Decision::default().request(live, MAIN), Step::Ask(live));
    }

    /// Closing again while a dialog is open or the stop runs never opens a
    /// second dialog and never closes behind the open one.
    #[test]
    fn a_second_request_is_ignored_while_a_close_is_under_way() {
        let mut decision = Decision::default();
        assert_eq!(decision.request(running(1), MAIN), Step::Ask(running(1)));
        assert_eq!(decision.request(running(1), MAIN), Step::Ignore, "asking");
        assert_eq!(
            decision.request(Live::default(), MAIN),
            Step::Ignore,
            "run ended"
        );
        assert_eq!(decision.answered(true), Step::Stop);
        assert_eq!(decision.request(running(1), MAIN), Step::Ignore, "stopping");
        assert_eq!(decision.stopped(false), Step::AskUnconfirmed(running(1)));
        assert_eq!(
            decision.request(running(1), MAIN),
            Step::Ignore,
            "asking again"
        );
    }

    /// "Go back" changes nothing: the app stays, and a later close asks
    /// again.
    #[test]
    fn going_back_changes_nothing() {
        let mut decision = Decision::default();
        decision.request(running(1), MAIN);
        assert_eq!(decision.answered(false), Step::Stay);
        assert_eq!(decision.request(running(1), MAIN), Step::Ask(running(1)));
    }

    /// "Stop and close" stops, and closes only once the stop answered a
    /// confirmed end; the app's own exit then passes.
    #[test]
    fn stop_then_close_once_the_end_is_confirmed() {
        let mut decision = Decision::default();
        decision.request(running(1), MAIN);
        assert_eq!(decision.answered(true), Step::Stop);
        assert_eq!(decision.stopped(true), Step::Close);
        assert_eq!(
            decision.request(running(1), Source::Exit { can_ask: true }),
            Step::Close,
            "the app's own exit passes"
        );
    }

    /// An end not confirmed asks again: close anyway, or go back.
    #[test]
    fn an_unconfirmed_end_asks_again() {
        let mut decision = Decision::default();
        decision.request(running(3), MAIN);
        decision.answered(true);
        assert_eq!(decision.stopped(false), Step::AskUnconfirmed(running(3)));
        assert_eq!(decision.answered_unconfirmed(false), Step::Stay);
        assert_eq!(decision.request(running(1), MAIN), Step::Ask(running(1)));
        decision.answered(true);
        decision.stopped(false);
        assert_eq!(decision.answered_unconfirmed(true), Step::Close);
    }

    /// An exit that cannot ask is never held.
    #[test]
    fn an_exit_that_cannot_ask_is_never_held() {
        let cannot = Source::Exit { can_ask: false };
        assert_eq!(Decision::default().request(running(3), cannot), Step::Close);
    }

    /// An answer or a stop result that arrives out of turn changes nothing.
    #[test]
    fn an_answer_out_of_turn_changes_nothing() {
        let mut decision = Decision::default();
        assert_eq!(decision.answered(true), Step::Ignore);
        assert_eq!(decision.stopped(true), Step::Ignore);
        assert_eq!(decision.answered_unconfirmed(true), Step::Ignore);
        assert_eq!(decision.unanswered(), Step::Ignore);
        assert_eq!(decision.request(running(1), MAIN), Step::Ask(running(1)));
    }

    /// The verifier's case: another window closed with nothing live decides
    /// nothing, so the main window's later close, with a run live, asks.
    #[test]
    fn closing_an_empty_auxiliary_window_does_not_authorize_later_exit() {
        let mut decision = Decision::default();
        assert_eq!(
            decision.request(Live::default(), Source::OtherWindow),
            Step::Close
        );
        assert_eq!(decision.request(running(1), MAIN), Step::Ask(running(1)));
    }

    /// A close let through that did not end the application latches
    /// nothing: back to idle, and a later close with a run live asks.
    #[test]
    fn a_close_that_did_not_end_the_application_latches_nothing() {
        let mut decision = Decision::default();
        assert_eq!(decision.request(Live::default(), MAIN), Step::Close);
        assert_eq!(decision.not_ended(), Step::Stay);
        assert_eq!(decision.request(running(1), MAIN), Step::Ask(running(1)));
        assert_eq!(decision.not_ended(), Step::Ignore, "only after a close");
    }

    /// S18, 2b: each dialog has an identity; once one is judged lost and
    /// another replaces it, only the new one may answer.
    #[test]
    fn only_the_current_dialog_may_answer() {
        let mut decision = Decision::default();
        decision.request(running(1), MAIN);
        let (first, _) = decision.open_dialog().expect("a dialog");
        assert_eq!(decision.for_dialog(first, Decision::unanswered), Step::Stay);
        assert_eq!(decision.request(running(1), MAIN), Step::Ask(running(1)));
        let (second, _) = decision.open_dialog().expect("a new dialog");
        assert_ne!(first, second);
        assert_eq!(
            decision.for_dialog(first, |decision| decision.answered(false)),
            Step::Ignore,
            "the lost dialog's late answer"
        );
        assert_eq!(
            decision.for_dialog(first, Decision::unanswered),
            Step::Ignore
        );
        assert_eq!(decision.open_dialog().map(|(id, _)| id), Some(second));
        assert_eq!(
            decision.for_dialog(second, |decision| decision.answered(false)),
            Step::Stay
        );
    }

    /// A dialog that never answers frees the next close, from either dialog.
    #[test]
    fn a_dialog_that_never_answers_frees_the_next_close() {
        let mut decision = Decision::default();
        decision.request(running(1), MAIN);
        assert_eq!(decision.unanswered(), Step::Stay);
        assert_eq!(decision.request(running(1), MAIN), Step::Ask(running(1)));
        decision.answered(true);
        decision.stopped(false);
        assert_eq!(decision.unanswered(), Step::Stay);
        assert_eq!(decision.request(running(2), MAIN), Step::Ask(running(2)));
    }

    /// A handled signal shuts down without asking.
    #[cfg(unix)]
    #[test]
    fn a_signal_shuts_down_without_asking() {
        assert_eq!(Decision::default().signalled(false), Step::ShutDown);
    }

    /// A signal wins over an open dialog or a stop; its answer and later
    /// closes then change nothing.
    #[cfg(unix)]
    #[test]
    fn a_signal_wins_over_an_open_dialog() {
        let mut decision = Decision::default();
        decision.request(running(1), MAIN);
        assert_eq!(decision.signalled(false), Step::ShutDown);
        assert_eq!(decision.answered(true), Step::Ignore);
        assert_eq!(decision.request(running(1), MAIN), Step::Ignore);
        let mut stopping = Decision::default();
        stopping.request(running(1), MAIN);
        stopping.answered(true);
        assert_eq!(stopping.signalled(true), Step::ShutDown, "while stopping");
        assert_eq!(stopping.stopped(true), Step::Ignore);
    }

    /// While a signal's stop runs, only a second interrupt cuts it short;
    /// any other signal is ignored.
    #[cfg(unix)]
    #[test]
    fn only_a_second_interrupt_cuts_the_shutdown_short() {
        let mut decision = Decision::default();
        assert_eq!(decision.signalled(false), Step::ShutDown);
        assert_eq!(
            decision.signalled(false),
            Step::Ignore,
            "a second SIGTERM or SIGHUP"
        );
        assert_eq!(
            decision.signalled(true),
            Step::ShutDownNow,
            "a second SIGINT"
        );
    }

    /// The first dialog says what runs and what each button does, with the
    /// count when more than one run is live; a launch still without a child
    /// is not counted as running.
    #[test]
    fn the_first_dialog_says_what_runs_and_what_each_button_does() {
        let one = ask_text(running(1));
        assert_eq!(one.title, "An agent is running");
        assert_eq!(
            one.message,
            "An agent is still running in Omnifrons.\n\n\
             Stop and close: stops the agent, then closes Omnifrons.\n\
             Go back: keeps Omnifrons open and the agent running."
        );
        assert_eq!((one.confirm, one.back), ("Stop and close", "Go back"));
        let with_a_ticket = Live {
            running: 1,
            starting: 1,
        };
        assert_eq!(ask_text(with_a_ticket), one, "one child and one ticket");
        let three = ask_text(running(3));
        assert_eq!(three.title, "3 agents are running");
        assert_eq!(
            three.message,
            "3 agents are still running in Omnifrons.\n\n\
             Stop and close: stops all 3 agents, then closes Omnifrons.\n\
             Go back: keeps Omnifrons open and the agents running."
        );
    }

    /// When only launches are pending the dialog says an agent is starting,
    /// with the same two buttons.
    #[test]
    fn the_first_dialog_says_an_agent_is_starting_when_only_launches_are_pending() {
        let one = ask_text(Live {
            running: 0,
            starting: 1,
        });
        assert_eq!(one.title, "An agent is starting");
        assert_eq!(
            one.message,
            "An agent is starting in Omnifrons.\n\n\
             Stop and close: stops the agent, then closes Omnifrons.\n\
             Go back: keeps Omnifrons open and lets the agent start."
        );
        assert_eq!((one.confirm, one.back), ("Stop and close", "Go back"));
        let two = ask_text(Live {
            running: 0,
            starting: 2,
        });
        assert_eq!(two.title, "2 agents are starting");
        assert_eq!(
            two.message,
            "2 agents are starting in Omnifrons.\n\n\
             Stop and close: stops all 2 agents, then closes Omnifrons.\n\
             Go back: keeps Omnifrons open and lets the agents start."
        );
    }

    /// The second dialog says the end was not confirmed and what each
    /// button does.
    #[test]
    fn the_second_dialog_says_the_end_was_not_confirmed() {
        let one = unconfirmed_text(running(1));
        assert_eq!(one.title, "The agent may still be running");
        assert_eq!(
            one.message,
            "Omnifrons could not confirm that the agent stopped. \
             It may go on running after Omnifrons closes.\n\n\
             Close anyway: closes Omnifrons now.\n\
             Go back: keeps Omnifrons open."
        );
        assert_eq!((one.confirm, one.back), ("Close anyway", "Go back"));
        let two = unconfirmed_text(running(2));
        assert_eq!(two.title, "Agents may still be running");
        assert_eq!(
            two.message,
            "Omnifrons could not confirm that all 2 agents stopped. \
             Some may go on running after Omnifrons closes.\n\n\
             Close anyway: closes Omnifrons now.\n\
             Go back: keeps Omnifrons open."
        );
    }

    #[test]
    fn s18_launch_only_is_vetoed() {
        let mut d = Decision::default();
        let live = Live {
            running: 0,
            starting: 1,
        };
        assert_eq!(d.request(live, MAIN), Step::Ask(live));
        assert_eq!(super::EXIT_WAIT, Duration::from_secs(12));
    }

    /// S18, 2a: with requests, answers and dialogs that never answer racing,
    /// a launch is never admitted while the decision says a dialog asks:
    /// the gate and the decision change together.
    #[test]
    fn the_gate_is_shut_whenever_a_dialog_asks() {
        use super::test_support::{NoScreen, TrackerGate as Gate};
        use crate::adapter_state::LaunchOrigin;

        let guard = CloseGuard::<tauri::Wry>::with_presenter(Arc::new(NoScreen));
        let gate = Gate::default();
        let leaks = std::sync::atomic::AtomicUsize::new(0);
        let begun = Instant::now();
        std::thread::scope(|scope| {
            let (guard, gate, leaks) = (&guard, &gate, &leaks);
            scope.spawn(move || {
                for _ in 0..20_000 {
                    let _ = guard.request(Source::MainWindow, Some(gate));
                }
            });
            scope.spawn(move || {
                for turn in 0..20_000 {
                    if turn % 3 == 0 {
                        guard.settle(Some(gate), Decision::unanswered);
                    } else {
                        guard.settle(Some(gate), |decision| decision.answered(false));
                    }
                }
            });
            scope.spawn(move || {
                for _ in 0..20_000 {
                    // Decision, then the gate: the lock order.
                    let decision = guard.decision.lock().expect("decision");
                    let admitted = gate.0.begin_launch(&LaunchOrigin::User).is_ok();
                    if decision.open_dialog().is_some() && admitted {
                        leaks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                }
            });
        });
        assert!(begun.elapsed() < Duration::from_secs(60), "bounded");
        assert_eq!(
            leaks.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "launches admitted while asking"
        );
    }

    /// The second dialog has an identity of its own: the first one's late
    /// answer does not answer it.
    #[test]
    fn the_second_dialog_has_its_own_identity() {
        let mut decision = Decision::default();
        decision.request(running(1), MAIN);
        let (first, _) = decision.open_dialog().expect("the first dialog");
        decision.answered(true);
        assert_eq!(decision.stopped(false), Step::AskUnconfirmed(running(1)));
        let (second, _) = decision.open_dialog().expect("the second dialog");
        assert_ne!(first, second);
        assert_eq!(
            decision.for_dialog(first, |decision| decision.answered_unconfirmed(true)),
            Step::Ignore
        );
    }

    /// A late "Stop and close" of a dialog that was replaced answers for
    /// nothing: no stop starts and the gate stays shut for the new dialog.
    #[test]
    fn a_replaced_dialog_s_late_confirm_answers_for_nothing() {
        use super::test_support::{NoScreen, TrackerGate};
        use crate::adapter_state::LaunchOrigin;
        let guard = CloseGuard::<tauri::Wry>::with_presenter(Arc::new(NoScreen));
        let gate = TrackerGate::default();
        assert_eq!(guard.request(MAIN, Some(&gate)), Step::Ask(running(1)));
        let (first, _) = guard
            .decision
            .lock()
            .expect("decision")
            .open_dialog()
            .expect("asking");
        guard.settle(Some(&gate), |decision| {
            decision.for_dialog(first, Decision::unanswered)
        });
        assert_eq!(guard.request(MAIN, Some(&gate)), Step::Ask(running(1)));
        assert_eq!(
            guard.answer_for(first, true, Some(&gate), Decision::answered),
            Step::Ignore
        );
        assert!(
            gate.0.begin_launch(&LaunchOrigin::User).is_err(),
            "the gate stays shut"
        );
        assert!(
            guard
                .decision
                .lock()
                .expect("decision")
                .open_dialog()
                .is_some()
        );
    }

    /// "Stop and close" keeps the gate shut while the stop runs.
    #[test]
    fn the_gate_stays_shut_while_the_stop_runs() {
        use super::test_support::{NoScreen, TrackerGate};
        use crate::adapter_state::LaunchOrigin;
        let guard = CloseGuard::<tauri::Wry>::with_presenter(Arc::new(NoScreen));
        let gate = TrackerGate::default();
        assert_eq!(guard.request(MAIN, Some(&gate)), Step::Ask(running(1)));
        let (id, _) = guard
            .decision
            .lock()
            .expect("decision")
            .open_dialog()
            .expect("asking");
        assert_eq!(
            guard.answer_for(id, true, Some(&gate), Decision::answered),
            Step::Stop
        );
        assert!(
            gate.0.begin_launch(&LaunchOrigin::User).is_err(),
            "shut while stopping"
        );
    }

    /// The application's exit request can ask only when it carries a code:
    /// a programmatic exit asks, the runtime's own exit after its last
    /// window cannot be held.
    #[test]
    fn a_programmatic_exit_asks_and_the_runtime_s_own_exit_cannot() {
        assert_eq!(Source::exit(Some(0)), Source::Exit { can_ask: true });
        assert_eq!(Source::exit(None), Source::Exit { can_ask: false });
        let mut decision = Decision::default();
        assert_eq!(
            decision.request(running(1), Source::exit(Some(0))),
            Step::Ask(running(1))
        );
        assert_eq!(
            Decision::default().request(running(1), Source::exit(None)),
            Step::Close
        );
    }

    /// Mutant no-pending: a launch in flight with no child yet is waited
    /// for, its child stopped, before the logs are awaited.
    #[test]
    fn a_launch_in_flight_is_stopped_before_the_logs_are_awaited() {
        let runs = Fake::with_runs(&[]);
        runs.state().landing.push((2, 7, KILLED));
        assert!(super::stop_all(&runs, Duration::from_secs(2)));
        assert_eq!(runs.calls(), ["stop 7", "logs"]);
    }

    /// The guard over Tauri's mock runtime (`tauri::test`). Not on Windows:
    /// a test binary that links the mock runtime lacks the application
    /// manifest there and does not load (`STATUS_ENTRYPOINT_NOT_FOUND`,
    /// tauri-apps/tauri #13419 and #13954), so the `test` feature is a
    /// dev-dependency only off Windows. The rules these check are held by
    /// the pure tests above wherever a test needs no runtime.
    ///
    /// Not tested by any of them: the wiring of the application's exit
    /// request, that its code reaches [`super::Source::exit`] and that a
    /// request held is vetoed with `prevent_exit`. Tauri's mock runtime
    /// leaves `request_exit` unimplemented, so it never emits an exit
    /// request with a code, and `RunEvent::ExitRequested` cannot be built
    /// in a test (its `ExitRequestApi` has no public constructor); only the
    /// stand-in probe exercises it. The rule itself, the code deciding
    /// whether the exit can ask, is `Source::exit`, tested above.
    #[cfg(not(windows))]
    mod runtime {
        use super::super::test_support::{Fake, KILLED, logged, running};
        use super::super::{CloseGuard, DialogText, MAIN_WINDOW, Presenter, Step};
        use super::MAIN;
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex};
        use std::time::{Duration, Instant};
        use tauri::test::MockRuntime;

        /// A dialog's answer, kept to be given.
        type Answer = Box<dyn FnOnce(bool) + Send>;

        /// A dialog on a fake screen: what was shown, the answers kept to be
        /// given (or dropped unanswered), and whether it is still present.
        struct FakePresenter {
            shown: Mutex<Vec<DialogText>>,
            answers: Mutex<Vec<Answer>>,
            drop_answers: AtomicBool,
            present: AtomicBool,
        }

        impl FakePresenter {
            fn new() -> Arc<Self> {
                Arc::new(Self {
                    shown: Mutex::default(),
                    answers: Mutex::default(),
                    drop_answers: AtomicBool::new(false),
                    present: AtomicBool::new(true),
                })
            }
            fn shown(&self) -> usize {
                self.shown.lock().expect("shown").len()
            }
            fn answer(&self, yes: bool) {
                let answer = self
                    .answers
                    .lock()
                    .expect("answers")
                    .pop()
                    .expect("a dialog");
                answer(yes);
            }
        }

        impl Presenter<MockRuntime> for FakePresenter {
            fn show(
                &self,
                _app: &tauri::AppHandle<MockRuntime>,
                text: &DialogText,
                answer: Box<dyn FnOnce(bool) + Send>,
            ) {
                self.shown.lock().expect("shown").push(text.clone());
                if self.drop_answers.load(Ordering::SeqCst) {
                    drop(answer);
                } else {
                    self.answers.lock().expect("answers").push(answer);
                }
            }
            fn present(&self, _app: &tauri::AppHandle<MockRuntime>, _text: &DialogText) -> bool {
                self.present.load(Ordering::SeqCst)
            }
        }

        fn guard_over(presenter: &Arc<FakePresenter>) -> CloseGuard<MockRuntime> {
            CloseGuard::with_presenter(presenter.clone())
        }

        /// The main window's close with a run live shuts the gate and asks;
        /// going back opens the gate again, and a launch is accepted.
        #[test]
        fn going_back_opens_the_gate_again() {
            let app = tauri::test::mock_app();
            let presenter = FakePresenter::new();
            let guard = guard_over(&presenter);
            let runs = Fake::with_runs(&[(1, KILLED)]);
            let step = guard.request(MAIN, Some(&runs));
            assert_eq!(step, Step::Ask(running(1)));
            assert!(runs.gate_shut(), "shut while the dialog is open");
            guard.follow(app.handle(), step, Some(runs.clone()));
            presenter.answer(false);
            assert!(!runs.gate_shut(), "open after going back");
        }

        /// A dialog whose callback is dropped unanswered (it could not be
        /// shown) opens the gate and frees the next close.
        #[test]
        fn a_dialog_dropped_unanswered_opens_the_gate_and_frees_the_close() {
            let app = tauri::test::mock_app();
            let presenter = FakePresenter::new();
            presenter.drop_answers.store(true, Ordering::SeqCst);
            let guard = guard_over(&presenter);
            let runs = Fake::with_runs(&[(1, KILLED)]);
            let step = guard.request(MAIN, Some(&runs));
            guard.follow(app.handle(), step, Some(runs.clone()));
            assert!(!runs.gate_shut(), "open once the dialog cannot answer");
            assert_eq!(guard.request(MAIN, Some(&runs)), Step::Ask(running(1)));
        }

        /// A dialog destroyed without an answer frees the next close, which
        /// asks again; a dialog still present is never doubled.
        #[test]
        fn a_destroyed_dialog_frees_the_next_close_and_a_present_one_is_never_doubled() {
            let app = tauri::test::mock_app();
            let presenter = FakePresenter::new();
            let guard = guard_over(&presenter);
            let runs = Fake::with_runs(&[(1, KILLED)]);
            let step = guard.request(MAIN, Some(&runs));
            guard.follow(app.handle(), step, Some(runs.clone()));
            guard.free_a_lost_dialog(app.handle(), Some(&runs));
            assert_eq!(
                guard.request(MAIN, Some(&runs)),
                Step::Ignore,
                "present: no second"
            );
            presenter.present.store(false, Ordering::SeqCst);
            guard.free_a_lost_dialog(app.handle(), Some(&runs));
            assert!(!runs.gate_shut(), "freed: the gate opened");
            assert_eq!(guard.request(MAIN, Some(&runs)), Step::Ask(running(1)));
        }

        /// The answer to the second dialog is logged.
        #[test]
        fn the_answer_to_the_second_dialog_is_logged() {
            let app = tauri::test::mock_app();
            let lines = logged(|| {
                let presenter = FakePresenter::new();
                let guard = guard_over(&presenter);
                let runs = Fake::with_runs(&[(1, None)]);
                guard.request(MAIN, Some(&runs));
                guard.decide(|decision| decision.answered(true));
                let step = guard.decide(|decision| decision.stopped(false));
                guard.follow(app.handle(), step, Some(runs.clone()));
                presenter.answer(false);
            });
            assert!(lines.contains("go back"), "{lines}");
        }

        /// Fails the test binary if `work` has not returned within 60 s: the
        /// mock runtime's loop never ends when its window is removed before it
        /// runs, and a test must fail by itself instead of waiting for ever.
        fn bounded(work: impl FnOnce()) {
            let done = Arc::new(AtomicBool::new(false));
            let watched = Arc::clone(&done);
            std::thread::spawn(move || {
                let begun = Instant::now();
                while !watched.load(Ordering::SeqCst) {
                    if begun.elapsed() > Duration::from_secs(60) {
                        eprintln!("a close-guard test on the mock runtime did not end in 60 s");
                        std::process::exit(101);
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            });
            work();
            done.store(true, Ordering::SeqCst);
        }

        /// A mock app with its main window, and a receiver told once its loop
        /// runs (messages sent before then are not delivered as events).
        fn mock_app_with_main_window() -> (
            tauri::App<MockRuntime>,
            tauri::WebviewWindow<MockRuntime>,
            std::sync::mpsc::Sender<()>,
            std::sync::mpsc::Receiver<()>,
        ) {
            let app = tauri::test::mock_builder()
                .build(tauri::test::mock_context(tauri::test::noop_assets()))
                .expect("the mock app");
            let window =
                tauri::WebviewWindowBuilder::new(&app, MAIN_WINDOW, tauri::WebviewUrl::default())
                    .build()
                    .expect("the main window");
            let (ready, running) = std::sync::mpsc::channel();
            (app, window, ready, running)
        }

        /// S18, 2c: the application's exit request looks for a lost dialog as
        /// a window's close does: the dialog that was destroyed without an
        /// answer is freed (the gate opens) before the exit is decided.
        #[test]
        fn an_exit_request_frees_a_lost_dialog_first() {
            let presenter = FakePresenter::new();
            let guard = guard_over(&presenter);
            let runs = Fake::with_runs(&[(1, KILLED)]);
            let (app, window, ready, running) = mock_app_with_main_window();
            let driver = {
                let (presenter, runs) = (Arc::clone(&presenter), runs.clone());
                std::thread::spawn(move || {
                    running
                        .recv_timeout(Duration::from_secs(10))
                        .expect("the loop runs");
                    window.close().expect("close");
                    let asked = Instant::now();
                    while presenter.shown() == 0 {
                        assert!(asked.elapsed() < Duration::from_secs(10), "never asked");
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    presenter.present.store(false, Ordering::SeqCst);
                    runs.state().calls.push("lost".into());
                    runs.state().running.clear();
                    window.destroy().expect("destroy");
                })
            };
            let events = runs.clone();
            bounded(move || {
                app.run(move |handle, event| {
                    if matches!(event, tauri::RunEvent::Ready) {
                        let _ = ready.send(());
                    }
                    guard.on_run_event(handle, &event, || Some(events.clone()));
                });
            });
            driver.join().expect("the driver");
            let calls = runs.calls();
            let lost = calls.iter().position(|call| call == "lost").expect("lost");
            assert_eq!(
                calls.get(lost + 1).map(String::as_str),
                Some("gate open"),
                "{calls:?}"
            );
        }

        /// The runtime's own exit, which cannot ask, stops the live runs as a
        /// user's Stop does before the shutdown, so a detached descendant the
        /// stop sweeps is not left behind.
        #[test]
        fn the_runtimes_exit_stops_the_runs_before_the_shutdown() {
            let presenter = FakePresenter::new();
            let guard = guard_over(&presenter);
            let runs = Fake::with_runs(&[(1, KILLED)]);
            let (app, window, ready, running) = mock_app_with_main_window();
            let destroyer = std::thread::spawn(move || {
                running
                    .recv_timeout(Duration::from_secs(10))
                    .expect("the loop runs");
                window.destroy().expect("destroy");
            });
            let events = runs.clone();
            bounded(move || {
                app.run(move |handle, event| {
                    if matches!(event, tauri::RunEvent::Ready) {
                        let _ = ready.send(());
                    }
                    guard.on_run_event(handle, &event, || Some(events.clone()));
                });
            });
            destroyer.join().expect("the destroyer");
            let calls = runs.calls();
            assert_eq!(presenter.shown(), 0, "not asked");
            let stop = calls
                .iter()
                .position(|call| call == "stop 1")
                .expect("stopped");
            let shutdown = calls
                .iter()
                .position(|call| call == "shutdown")
                .expect("shut down");
            assert!(stop < shutdown, "{calls:?}");
        }

        /// End to end on the mock runtime: the main window's close with a run
        /// live is held (the veto applied) and asks; going back opens the gate;
        /// with nothing live the next close goes through, and the runtime's
        /// exit ends the runs and shuts the supervisor down, last.
        #[test]
        fn the_close_is_held_while_a_run_is_live_and_the_exit_shuts_down() {
            let presenter = FakePresenter::new();
            let guard = guard_over(&presenter);
            let runs = Fake::with_runs(&[(1, KILLED)]);
            let (app, window, ready, running) = mock_app_with_main_window();
            let driver = {
                let (presenter, runs) = (Arc::clone(&presenter), runs.clone());
                std::thread::spawn(move || {
                    running
                        .recv_timeout(Duration::from_secs(10))
                        .expect("the loop runs");
                    window.close().expect("close");
                    let asked = Instant::now();
                    while presenter.shown() == 0 {
                        assert!(asked.elapsed() < Duration::from_secs(10), "never asked");
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    runs.state().calls.push("asked".into());
                    presenter.answer(false);
                    runs.state().running.clear();
                    window.close().expect("the window is still there");
                })
            };
            let events = runs.clone();
            bounded(move || {
                app.run(move |handle, event| {
                    if matches!(event, tauri::RunEvent::Ready) {
                        let _ = ready.send(());
                    }
                    guard.on_run_event(handle, &event, || Some(events.clone()));
                });
            });
            driver.join().expect("the driver");
            assert_eq!(
                runs.calls(),
                [
                    "gate shut",
                    "asked",
                    "gate open",
                    "gate shut",
                    "gate shut",
                    "gate shut",
                    "logs",
                    "shutdown"
                ],
                "held, went back, closed, exit requested, ended at the exit"
            );
        }

        #[test]
        fn s18_a_lost_dialog_cannot_answer_for_its_replacement() {
            let app = tauri::test::mock_app();
            let presenter = FakePresenter::new();
            let guard = guard_over(&presenter);
            let runs = Fake::with_runs(&[(1, KILLED)]);
            guard.follow(
                app.handle(),
                guard.request(MAIN, Some(&runs)),
                Some(runs.clone()),
            );
            presenter.present.store(false, Ordering::SeqCst);
            guard.free_a_lost_dialog(app.handle(), Some(&runs));
            guard.follow(
                app.handle(),
                guard.request(MAIN, Some(&runs)),
                Some(runs.clone()),
            );
            let stale = presenter.answers.lock().unwrap().remove(0);
            stale(false);
            assert!(runs.gate_shut());
            assert_eq!(guard.request(MAIN, Some(&runs)), Step::Ignore);
        }
    }
}
