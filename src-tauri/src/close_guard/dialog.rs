//! The close dialog on screen (S18): the native dialog the plugin shows,
//! and, on Linux, whether it still exists.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Runtime};
use tauri_plugin_dialog::{DialogExt as _, MessageDialogButtons, MessageDialogKind};

use super::DialogText;

/// The dialog's buttons: the one that goes on first, as the dialog plugin's
/// "OK" (its callback answers `true` for it), the one that goes back second,
/// as its "Cancel", which dismissing the dialog also answers.
pub(crate) fn buttons(text: &DialogText) -> MessageDialogButtons {
    MessageDialogButtons::OkCancelCustom(text.confirm.to_string(), text.back.to_string())
}

/// What the close path needs of the screen: the native dialog.
pub(crate) trait Presenter<R: Runtime>: Send + Sync + 'static {
    /// Show `text`; `answer` gets `true` for its confirm button. Never
    /// blocks the calling thread. Dropping `answer` unanswered means the
    /// dialog will not answer.
    fn show(&self, app: &AppHandle<R>, text: &DialogText, answer: Box<dyn FnOnce(bool) + Send>);
    /// Whether the dialog showing `text` is, or may still be, on screen.
    /// Called on the main thread.
    fn present(&self, app: &AppHandle<R>, text: &DialogText) -> bool;
}

/// The native dialog (`tauri_plugin_dialog`): a warning, shown without
/// blocking the main thread, its callback run on another thread.
///
/// On Linux it also tells whether the dialog it showed still exists: the
/// plugin's GTK dialog answers nothing when it is destroyed without a
/// response, so a close request asks GTK ([`gtk_dialog_exists`]). After
/// showing a dialog it looks for it on the main thread every
/// [`SEEN_POLL`] until it is seen ([`NativeDialogs::watch_appearance`]).
/// A dialog not found after it was seen is gone; one never seen is presumed
/// on its way for [`APPEARANCE_GRACE`], then gone, so a dialog that is only
/// slow to appear is not shown twice. On macOS and Windows a dialog is
/// presumed present until it answers or its callback is dropped.
pub(crate) struct NativeDialogs {
    shown: Arc<Mutex<Option<Shown>>>,
    /// Whether the dialog is a toplevel window now: [`gtk_dialog_exists`].
    exists: fn(&DialogText) -> bool,
}

impl Default for NativeDialogs {
    fn default() -> Self {
        Self {
            shown: Arc::default(),
            exists: gtk_dialog_exists,
        }
    }
}

/// The dialog [`NativeDialogs`] showed last.
struct Shown {
    title: String,
    at: Instant,
    seen: bool,
}

/// How long a dialog never seen on screen is presumed on its way.
const APPEARANCE_GRACE: Duration = Duration::from_secs(5);

/// How often a dialog not yet seen is looked for.
const SEEN_POLL: Duration = Duration::from_millis(100);

impl NativeDialogs {
    /// Look for the dialog showing `text` on the main thread every
    /// [`SEEN_POLL`], for at most [`APPEARANCE_GRACE`], and mark it seen once
    /// found; stops early when another dialog replaced it. So a dialog
    /// destroyed soon after it appeared is known to be gone.
    fn watch_appearance<R: Runtime>(&self, app: &AppHandle<R>, text: &DialogText) {
        let (shown, exists, app, text) = (
            Arc::clone(&self.shown),
            self.exists,
            app.clone(),
            text.clone(),
        );
        let Some(at) = lock(&shown).as_ref().map(|shown| shown.at) else {
            return;
        };
        let watch = move || {
            while at.elapsed() < APPEARANCE_GRACE {
                std::thread::sleep(SEEN_POLL);
                let (found, answer) = std::sync::mpsc::channel();
                let looked = text.clone();
                if app
                    .run_on_main_thread(move || {
                        let _ = found.send(exists(&looked));
                    })
                    .is_err()
                {
                    return;
                }
                let seen = answer.recv_timeout(APPEARANCE_GRACE).unwrap_or(false);
                let mut shown = lock(&shown);
                match shown.as_mut() {
                    Some(shown) if shown.at == at => {
                        if seen {
                            shown.seen = true;
                            return;
                        }
                    }
                    _ => return,
                }
            }
        };
        if std::thread::Builder::new()
            .name("omnifrons-close-dialog".to_string())
            .spawn(watch)
            .is_err()
        {
            tracing::warn!("could not watch the close dialog appear");
        }
    }
}

/// The last dialog shown, as a panicking holder left it.
fn lock(shown: &Mutex<Option<Shown>>) -> std::sync::MutexGuard<'_, Option<Shown>> {
    shown.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<R: Runtime> Presenter<R> for NativeDialogs {
    fn show(&self, app: &AppHandle<R>, text: &DialogText, answer: Box<dyn FnOnce(bool) + Send>) {
        *lock(&self.shown) = Some(Shown {
            title: text.title.clone(),
            at: Instant::now(),
            seen: false,
        });
        self.watch_appearance(app, text);
        app.dialog()
            .message(text.message.clone())
            .title(text.title.clone())
            .kind(MessageDialogKind::Warning)
            .buttons(buttons(text))
            .show(answer);
    }

    fn present(&self, _app: &AppHandle<R>, text: &DialogText) -> bool {
        let mut shown = lock(&self.shown);
        let Some(shown) = shown.as_mut().filter(|shown| shown.title == text.title) else {
            return false;
        };
        if (self.exists)(text) {
            shown.seen = true;
            true
        } else {
            !shown.seen && shown.at.elapsed() < APPEARANCE_GRACE
        }
    }
}

/// Whether a GTK message dialog with exactly `text`'s title and message is
/// a toplevel window now: ours, never the window's give-up message or a
/// file chooser. Main thread only.
#[cfg(target_os = "linux")]
fn gtk_dialog_exists(text: &DialogText) -> bool {
    use gtk::prelude::*;
    gtk::Window::list_toplevels()
        .into_iter()
        .filter_map(|window| window.downcast::<gtk::MessageDialog>().ok())
        .any(|dialog| {
            dialog.title().as_deref() == Some(text.title.as_str())
                && dialog
                    .property::<Option<String>>("secondary-text")
                    .as_deref()
                    == Some(text.message.as_str())
        })
}

/// Off Linux a dialog is presumed present until it answers.
#[cfg(not(target_os = "linux"))]
fn gtk_dialog_exists(_text: &DialogText) -> bool {
    true
}

/// Held by a dialog's callback until it answers. Dropped unanswered (the
/// dialog plugin drops the callback when the dialog cannot be shown), it
/// runs its closure, which frees the close.
pub(crate) struct Unanswered(Option<Box<dyn FnOnce() + Send>>);

impl Drop for Unanswered {
    fn drop(&mut self) {
        if let Some(lost) = self.0.take() {
            lost();
        }
    }
}

impl Unanswered {
    pub(crate) fn new(lost: impl FnOnce() + Send + 'static) -> Self {
        Self(Some(Box::new(lost)))
    }

    /// The dialog answered.
    pub(crate) fn answered(mut self) {
        self.0 = None;
    }
}

#[cfg(test)]
mod tests {
    use super::buttons;
    use crate::close_guard::ask_text;
    use crate::close_guard::test_support::running;

    /// The button that goes on is the plugin's "OK" (answered `true`), the
    /// one that goes back its "Cancel", which dismissing also answers.
    #[test]
    fn the_confirm_button_is_the_one_answered_true() {
        let text = ask_text(running(1));
        match buttons(&text) {
            tauri_plugin_dialog::MessageDialogButtons::OkCancelCustom(ok, cancel) => {
                assert_eq!(
                    (ok.as_str(), cancel.as_str()),
                    ("Stop and close", "Go back")
                );
            }
            other => panic!("{other:?}"),
        }
    }

    /// Over Tauri's mock runtime: not on Windows, where a test binary that
    /// links it does not load (`close_guard::tests::runtime` says why).
    #[cfg(not(windows))]
    mod runtime {
        use super::super::{NativeDialogs, Presenter, Shown};
        use crate::close_guard::test_support::running;
        use crate::close_guard::{DialogText, ask_text};
        use std::sync::{Arc, Mutex};
        use std::time::{Duration, Instant};
        use tauri::test::MockRuntime;

        /// A dialog seen on screen soon after it was shown, then destroyed, is
        /// known to be gone at once: its appearance is watched, not only asked
        /// at the next close.
        #[test]
        fn a_dialog_destroyed_soon_after_it_appeared_is_known_to_be_gone() {
            static ON_SCREEN: std::sync::atomic::AtomicBool =
                std::sync::atomic::AtomicBool::new(true);
            let app = tauri::test::mock_app();
            let text = ask_text(running(1));
            let dialogs = NativeDialogs {
                shown: Arc::new(Mutex::new(Some(Shown {
                    title: text.title.clone(),
                    at: Instant::now(),
                    seen: false,
                }))),
                exists: |_| ON_SCREEN.load(std::sync::atomic::Ordering::SeqCst),
            };
            dialogs.watch_appearance(app.handle(), &text);
            let begun = Instant::now();
            while !dialogs
                .shown
                .lock()
                .expect("shown")
                .as_ref()
                .is_some_and(|shown| shown.seen)
            {
                assert!(begun.elapsed() < Duration::from_secs(3), "never seen");
                std::thread::sleep(Duration::from_millis(20));
            }
            ON_SCREEN.store(false, std::sync::atomic::Ordering::SeqCst);
            assert!(!Presenter::<MockRuntime>::present(
                &dialogs,
                app.handle(),
                &text
            ));
        }

        /// The native dialog is identified by its own title; once seen and then
        /// gone it is lost; never seen, it is presumed on its way for a grace,
        /// then lost.
        #[test]
        fn the_native_dialog_is_lost_only_once_gone_or_never_seen_past_the_grace() {
            let app = tauri::test::mock_app();
            let text = ask_text(running(1));
            let other = ask_text(running(2));
            let present = |exists: fn(&DialogText) -> bool, seen: bool, age: Duration| {
                let dialogs = NativeDialogs {
                    shown: Arc::new(Mutex::new(Some(Shown {
                        title: text.title.clone(),
                        at: Instant::now().checked_sub(age).expect("age"),
                        seen,
                    }))),
                    exists,
                };
                (
                    Presenter::<MockRuntime>::present(&dialogs, app.handle(), &text),
                    Presenter::<MockRuntime>::present(&dialogs, app.handle(), &other),
                )
            };
            let zero = Duration::ZERO;
            assert_eq!(
                present(|_| true, false, zero),
                (true, false),
                "on screen; not another"
            );
            assert_eq!(
                present(|_| false, true, zero),
                (false, false),
                "seen, then gone"
            );
            assert_eq!(
                present(|_| false, false, zero),
                (true, false),
                "not seen yet"
            );
            let late = super::super::APPEARANCE_GRACE + Duration::from_millis(1);
            assert_eq!(
                present(|_| false, false, late),
                (false, false),
                "never seen"
            );
        }
    }
}
