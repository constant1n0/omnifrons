//! Linux only: the main window comes back by itself when its `WebKitGTK` web
//! process dies (RM-4, VP-S15), and the agent panel then recovers the kept
//! run on mount (`crate::kept_run`). Neither Tauri nor wry handles
//! `WebKitGTK`'s `web-process-terminated` signal; macOS has Tauri's own hook
//! and is left as it is.
//!
//! [`decide`] is pure, its time injected: a crash or an exceeded memory
//! limit reloads, at most [`MAX_RELOADS_IN_WINDOW`] times within
//! [`RELOAD_WINDOW`]; the next death within that window gives up, once,
//! with a native dialog, since the page that would show a message is gone.
//! A termination asked for through `WebKit`'s own API is left alone.
//!
//! [`recovery`] is pure too: until a load has been committed once, a reload
//! loads the address the window had when it was watched instead, since
//! `WebKit` has no address to reload after a web process that died before
//! its first commit (the window would stay blank). Commits are followed
//! with the `load-changed` signal.
//!
//! The signal handler never lets a panic cross the FFI boundary. It acts
//! first and then writes one short line to the device log, on the GTK main
//! thread as every other main-thread log does, and waits for nothing else.
//! The line names the reason and the action only: never a URL, a prompt or
//! a frame.

use std::time::{Duration, Instant};

/// At most this many reloads within [`RELOAD_WINDOW`].
pub(crate) const MAX_RELOADS_IN_WINDOW: usize = 3;
/// The span over which [`MAX_RELOADS_IN_WINDOW`] is counted.
pub(crate) const RELOAD_WINDOW: Duration = Duration::from_secs(60);

/// The native message shown once when the window is not reloaded again.
pub(crate) const GIVE_UP_MESSAGE: &str = "The Omnifrons window stopped responding several \
times, so it will not be reloaded again. An agent that is running goes on working. To use \
the window again, close Omnifrons and open it again.";

/// Why the web process ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Termination {
    Crashed,
    ExceededMemory,
    /// Ended through `WebKit`'s own API, which only this process can call.
    ByOurApi,
    /// A reason this `WebKitGTK` version does not name; handled as a crash.
    Unknown,
}

impl Termination {
    fn as_str(self) -> &'static str {
        match self {
            Self::Crashed => "crashed",
            Self::ExceededMemory => "exceeded-memory-limit",
            Self::ByOurApi => "terminated-by-api",
            Self::Unknown => "unknown",
        }
    }

    fn from_webkit(reason: webkit2gtk::WebProcessTerminationReason) -> Self {
        use webkit2gtk::WebProcessTerminationReason as Reason;
        match reason {
            Reason::Crashed => Self::Crashed,
            Reason::ExceededMemoryLimit => Self::ExceededMemory,
            Reason::TerminatedByApi => Self::ByOurApi,
            _ => Self::Unknown,
        }
    }
}

/// What to do about a dead web process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    Reload,
    GiveUp,
    Leave,
}

/// Reload or give up, given the reason and the times of the earlier
/// reloads. Only those less than [`RELOAD_WINDOW`] before `now` count.
pub(crate) fn decide(reason: Termination, earlier: &[Instant], now: Instant) -> Decision {
    if reason == Termination::ByOurApi {
        return Decision::Leave;
    }
    let recent = earlier
        .iter()
        .filter(|reload| now.saturating_duration_since(**reload) < RELOAD_WINDOW)
        .count();
    if recent < MAX_RELOADS_IN_WINDOW {
        Decision::Reload
    } else {
        Decision::GiveUp
    }
}

/// The reloads of one window, and whether it was given up on.
#[derive(Debug, Default)]
pub(crate) struct RestartGuard {
    reloads: Vec<Instant>,
    gave_up: bool,
}

impl RestartGuard {
    /// Records a death at `now` and answers what to do. After giving up,
    /// every later death is left alone, so the dialog shows once.
    pub(crate) fn on_termination(&mut self, reason: Termination, now: Instant) -> Decision {
        if self.gave_up {
            return Decision::Leave;
        }
        self.reloads
            .retain(|reload| now.saturating_duration_since(*reload) < RELOAD_WINDOW);
        let decision = decide(reason, &self.reloads, now);
        match decision {
            Decision::Reload => self.reloads.push(now),
            Decision::GiveUp => self.gave_up = true,
            Decision::Leave => {}
        }
        decision
    }
}

/// How a decision is carried out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Reload,
    /// Load the address the window had when it was watched.
    LoadFirstAddress,
    GiveUp,
    Leave,
}

impl Action {
    fn as_str(self) -> &'static str {
        match self {
            Self::Reload => "reload",
            Self::LoadFirstAddress => "load-first-address",
            Self::GiveUp => "give-up",
            Self::Leave => "leave",
        }
    }
}

/// Carries out `decision`, knowing whether a load was ever committed and
/// whether the window's own address was known.
pub(crate) fn recovery(decision: Decision, committed: bool, has_address: bool) -> Action {
    match decision {
        Decision::Reload if !committed && has_address => Action::LoadFirstAddress,
        Decision::Reload => Action::Reload,
        Decision::GiveUp => Action::GiveUp,
        Decision::Leave => Action::Leave,
    }
}

/// Watches the main window's web process. A missing window is logged and
/// left alone.
pub(crate) fn watch_main_window(app: &tauri::App) -> tauri::Result<()> {
    use tauri::Manager as _;
    let Some(window) = app.get_webview_window("main") else {
        tracing::warn!("no main window whose web process could be watched");
        return Ok(());
    };
    let handle = app.handle().clone();
    window.with_webview(move |platform| {
        use webkit2gtk::WebViewExt as _;
        let webview = platform.inner();
        // While the first load is pending this already reads the app's own
        // address (`tauri://localhost`).
        let first_address = webview
            .uri()
            .map(|uri| uri.to_string())
            .filter(|uri| !uri.is_empty());
        let committed = std::rc::Rc::new(std::cell::Cell::new(false));
        let seen = std::rc::Rc::clone(&committed);
        webview.connect_load_changed(move |_, event| {
            if event == webkit2gtk::LoadEvent::Committed {
                seen.set(true);
            }
        });
        let guard = std::cell::RefCell::new(RestartGuard::default());
        webview.connect_web_process_terminated(move |webview, reason| {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                on_terminated(
                    &guard,
                    committed.get(),
                    first_address.as_deref(),
                    webview,
                    reason,
                    &handle,
                );
            }));
        });
    })
}

/// The signal handler's body, run on the GTK main thread: it acts, then
/// writes one short log line, and waits for nothing else.
fn on_terminated(
    guard: &std::cell::RefCell<RestartGuard>,
    committed: bool,
    first_address: Option<&str>,
    webview: &webkit2gtk::WebView,
    reason: webkit2gtk::WebProcessTerminationReason,
    handle: &tauri::AppHandle,
) {
    use tauri_plugin_dialog::DialogExt as _;
    use webkit2gtk::WebViewExt as _;
    let termination = Termination::from_webkit(reason);
    let Ok(mut guard) = guard.try_borrow_mut() else {
        return;
    };
    let decision = guard.on_termination(termination, Instant::now());
    // Released before acting: a reload can emit this signal again, nested.
    drop(guard);
    let action = recovery(decision, committed, first_address.is_some());
    match (action, first_address) {
        (Action::LoadFirstAddress, Some(address)) => webview.load_uri(address),
        (Action::Reload | Action::LoadFirstAddress, _) => webview.reload(),
        // `show` posts to the event loop and waits on its own thread.
        (Action::GiveUp, _) => handle
            .dialog()
            .message(GIVE_UP_MESSAGE)
            .title("Omnifrons")
            .kind(tauri_plugin_dialog::MessageDialogKind::Warning)
            .show(|_| {}),
        (Action::Leave, _) => {}
    }
    tracing::warn!(
        reason = termination.as_str(),
        decision = action.as_str(),
        "the main window's web process ended"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(base: Instant, secs: u64) -> Instant {
        base + Duration::from_secs(secs)
    }

    #[test]
    fn a_crash_or_exceeded_memory_reloads_while_under_the_limit() {
        let base = Instant::now();
        let two = [at(base, 0), at(base, 10)];
        for reason in [
            Termination::Crashed,
            Termination::ExceededMemory,
            Termination::Unknown,
        ] {
            assert_eq!(decide(reason, &[], at(base, 20)), Decision::Reload);
            assert_eq!(decide(reason, &two, at(base, 20)), Decision::Reload);
        }
    }

    #[test]
    fn a_termination_by_our_own_api_is_left_alone() {
        let base = Instant::now();
        assert_eq!(decide(Termination::ByOurApi, &[], base), Decision::Leave);
        let three = [at(base, 0), at(base, 1), at(base, 2)];
        assert_eq!(
            decide(Termination::ByOurApi, &three, at(base, 3)),
            Decision::Leave
        );
    }

    #[test]
    fn the_death_after_the_limit_within_the_window_gives_up() {
        let base = Instant::now();
        let three = [at(base, 0), at(base, 1), at(base, 2)];
        assert_eq!(
            decide(Termination::Crashed, &three, at(base, 59)),
            Decision::GiveUp
        );
        assert_eq!(MAX_RELOADS_IN_WINDOW, 3);
        assert_eq!(RELOAD_WINDOW, Duration::from_secs(60));
    }

    #[test]
    fn a_reload_a_full_window_ago_no_longer_counts() {
        let base = Instant::now();
        let three = [at(base, 0), at(base, 30), at(base, 40)];
        assert_eq!(
            decide(Termination::Crashed, &three, at(base, 60)),
            Decision::Reload
        );
        assert_eq!(
            decide(Termination::Crashed, &three, at(base, 59)),
            Decision::GiveUp
        );
    }

    #[test]
    fn the_guard_reloads_three_times_then_gives_up_once() {
        let base = Instant::now();
        let mut guard = RestartGuard::default();
        let decisions: Vec<_> = (0..6)
            .map(|second| guard.on_termination(Termination::Crashed, at(base, second)))
            .collect();
        assert_eq!(
            decisions,
            [
                Decision::Reload,
                Decision::Reload,
                Decision::Reload,
                Decision::GiveUp,
                Decision::Leave,
                Decision::Leave,
            ]
        );
        // Given up for good, even after the window has passed.
        assert_eq!(
            guard.on_termination(Termination::Crashed, at(base, 600)),
            Decision::Leave
        );
    }

    #[test]
    fn the_guard_keeps_reloading_deaths_spread_over_time_and_stays_bounded() {
        let base = Instant::now();
        let mut guard = RestartGuard::default();
        for minute in 0..100 {
            assert_eq!(
                guard.on_termination(Termination::Crashed, at(base, minute * 25)),
                Decision::Reload
            );
        }
        assert!(guard.reloads.len() <= MAX_RELOADS_IN_WINDOW);
    }

    #[test]
    fn the_guard_does_not_count_a_termination_by_our_own_api() {
        let base = Instant::now();
        let mut guard = RestartGuard::default();
        for second in 0..5 {
            assert_eq!(
                guard.on_termination(Termination::ByOurApi, at(base, second)),
                Decision::Leave
            );
        }
        assert_eq!(
            guard.on_termination(Termination::Crashed, at(base, 6)),
            Decision::Reload
        );
    }

    #[test]
    fn rolling_window_does_not_reset_the_whole_batch() {
        let base = Instant::now();
        let ns = |n: u64| base + Duration::from_nanos(n);
        let mut guard = RestartGuard::default();
        let steps = [
            (Termination::Crashed, 0, Decision::Reload),
            (Termination::ExceededMemory, 1, Decision::Reload),
            (Termination::Unknown, 2, Decision::Reload),
            (Termination::ByOurApi, 59_999_999_999, Decision::Leave),
            (Termination::Unknown, 60_000_000_000, Decision::Reload),
            (Termination::ByOurApi, 60_000_000_000, Decision::Leave),
            (
                Termination::ExceededMemory,
                60_000_000_000,
                Decision::GiveUp,
            ),
            (Termination::Crashed, 180_000_000_000, Decision::Leave),
        ];
        for (reason, at_ns, expected) in steps {
            assert_eq!(guard.on_termination(reason, ns(at_ns)), expected, "{at_ns}");
            assert!(guard.reloads.len() <= MAX_RELOADS_IN_WINDOW);
        }
    }

    #[test]
    fn before_the_first_commit_a_reload_loads_the_window_s_own_address() {
        assert_eq!(
            recovery(Decision::Reload, false, true),
            Action::LoadFirstAddress
        );
    }

    #[test]
    fn after_a_commit_or_without_an_address_a_reload_reloads() {
        assert_eq!(recovery(Decision::Reload, true, true), Action::Reload);
        assert_eq!(recovery(Decision::Reload, true, false), Action::Reload);
        assert_eq!(recovery(Decision::Reload, false, false), Action::Reload);
    }

    #[test]
    fn giving_up_and_leaving_do_not_depend_on_the_commit() {
        for committed in [false, true] {
            for has_address in [false, true] {
                assert_eq!(
                    recovery(Decision::GiveUp, committed, has_address),
                    Action::GiveUp
                );
                assert_eq!(
                    recovery(Decision::Leave, committed, has_address),
                    Action::Leave
                );
            }
        }
    }

    #[test]
    fn the_message_is_exactly_the_approved_text() {
        assert_eq!(
            GIVE_UP_MESSAGE,
            "The Omnifrons window stopped responding several times, so it will not be \
             reloaded again. An agent that is running goes on working. To use the window \
             again, close Omnifrons and open it again."
        );
    }
}
