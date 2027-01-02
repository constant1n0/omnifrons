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
//! The signal handler does no blocking work and never lets a panic cross
//! the FFI boundary. Its log line names the reason and the decision only:
//! never a URL, a prompt or a frame.

use std::time::{Duration, Instant};

/// At most this many reloads within [`RELOAD_WINDOW`].
pub(crate) const MAX_RELOADS_IN_WINDOW: usize = 3;
/// The span over which [`MAX_RELOADS_IN_WINDOW`] is counted.
pub(crate) const RELOAD_WINDOW: Duration = Duration::from_secs(60);

/// The native message shown once when the window is not reloaded again.
pub(crate) const GIVE_UP_MESSAGE: &str = "The Omnifrons window stopped responding several \
times, so it will not be reloaded again. An agent that is running goes on until Omnifrons \
is closed. To use the window again, close Omnifrons and open it again.";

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

impl Decision {
    fn as_str(self) -> &'static str {
        match self {
            Self::Reload => "reload",
            Self::GiveUp => "give-up",
            Self::Leave => "leave",
        }
    }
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
        let guard = std::cell::RefCell::new(RestartGuard::default());
        platform
            .inner()
            .connect_web_process_terminated(move |webview, reason| {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    on_terminated(&guard, webview, reason, &handle);
                }));
            });
    })
}

/// The signal handler's body, run on the GTK main thread: no blocking work.
fn on_terminated(
    guard: &std::cell::RefCell<RestartGuard>,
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
    drop(guard);
    tracing::warn!(
        reason = termination.as_str(),
        decision = decision.as_str(),
        "the main window's web process ended"
    );
    match decision {
        Decision::Reload => webview.reload(),
        // `show` posts to the event loop and waits on its own thread.
        Decision::GiveUp => handle
            .dialog()
            .message(GIVE_UP_MESSAGE)
            .title("Omnifrons")
            .kind(tauri_plugin_dialog::MessageDialogKind::Warning)
            .show(|_| {}),
        Decision::Leave => {}
    }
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
    fn the_message_says_what_happened_what_goes_on_and_the_way_out() {
        assert!(GIVE_UP_MESSAGE.contains("stopped responding several times"));
        assert!(
            GIVE_UP_MESSAGE.contains("An agent that is running goes on until Omnifrons is closed")
        );
        assert!(GIVE_UP_MESSAGE.contains("close Omnifrons and open it again"));
    }
}
