//! Tauri 2 desktop shell for Omnifrons: the outer adapter at the renderer
//! boundary (adr/0002-desktop-technology-stack.md § Privilege and IPC
//! boundary; docs/target-architecture.md § Components and trust
//! boundaries: `untrusted renderer -> typed IPC -> application
//! coordinators`). Nothing depends on this crate
//! (docs/repository-layout.md § Crate map).

mod adapter_state;
mod close_guard;
mod device_log;
mod executable_state;
mod handoff_state;
mod harness_log;
mod health;
mod ipc;
mod kept_run;
mod lock_recovery;
mod memory_state;
mod outbox_state;
mod provider_state;
mod publication_state;
mod vault_state;
#[cfg(target_os = "linux")]
mod web_process;
mod wrong_root_state;

use adapter_state::AdapterState;
use executable_state::ExecutableState;
use health::ShellHealth;
use ipc::catalog_repair::{catalog_repair, catalog_repair_preview};
use ipc::commands::{
    adapters_list, approvals_list, candidates_list, executable_approve, executable_pick_and_probe,
    executable_revoke, harness_attach, harness_kept_run, harness_observe, harness_send_input,
    harness_spawn, harness_stop, outbox_status, workspace_current, workspace_pick,
};
use ipc::definition::{
    definition_apply, definition_create_apply, definition_create_fields, definition_create_preview,
    definition_hosts, definition_preview, definition_status, definition_switch_check,
    definition_verify,
};
use ipc::guidance::{
    guidance_apply, guidance_pin, guidance_preview, guidance_remove, guidance_restore,
    guidance_snapshots, guidance_status,
};
use ipc::handoff::{
    handoff_approve, handoff_cancel, handoff_claim, handoff_cleanup_stale,
    handoff_confirm_public_remote, handoff_consent_check, handoff_consent_grant,
    handoff_discard_unreadable, handoff_list_claimed, handoff_list_remote, handoff_list_sent,
    handoff_prepare, handoff_publish, handoff_receive_preview, handoff_resume_cancel,
    handoff_resume_prepare, handoff_resume_release, handoff_resume_release_preview,
    handoff_resume_start,
};
use ipc::memory::{
    memory_approve, memory_configure, memory_pick_and_probe, memory_publish, memory_receive,
    memory_status,
};
use ipc::provider::{
    artifact_hydrate, artifact_retry_upload, provider_approve, provider_pick_and_probe,
    provider_status,
};
use ipc::publication::{artifact_approve, artifact_publish, publications_list};
use ipc::recovery::{recovery_approve, recovery_list};
use ipc::switch::{
    SwitchCheckpoints, switch_cancel, switch_list_pending, switch_prepare, switch_restart,
};
use ipc::vault::{vault_check, vault_pick, vault_status};
use ipc::wrong_root::{misplaced_list, misplaced_remedy, wrongroot_scan, wrongroot_status};
use memory_state::{MemorySetup, RunEndClock};
use omnifrons_supervisor::TokioProcessSupervisor;
use outbox_state::OutboxState;
use provider_state::ProviderSetup;
use publication_state::PublicationState;
use std::io::Write as _;
use tauri::Manager as _;
use vault_state::VaultState;
use wrong_root_state::WrongRootState;

/// Typed IPC command: the renderer's only way to read this shell's
/// name, version, and process-supervision containment status.
///
/// A thin wrapper over the pure [`health::health`] function, kept
/// deliberately free of any Tauri-specific logic so the payload shape is
/// unit-tested without a Tauri runtime.
#[tauri::command]
fn shell_health() -> ShellHealth {
    health::health()
}

/// Build and run the Tauri application.
///
/// `#[cfg_attr(mobile, tauri::mobile_entry_point)]` is inert on desktop
/// builds (this crate declares no mobile crate-type); it is kept only to
/// match Tauri's standard scaffold shape.
///
/// # Panics
///
/// Panics if the Tauri application fails to build or exits with an error
/// (for example, an invalid `tauri.conf.json` or a `WebView` that failed
/// to initialize), if `tauri::process::current_binary` cannot resolve this
/// process's own path (the demo harness launcher), if this platform's
/// application-local data directory cannot be resolved, or if the
/// approval store under it could not be opened.
#[cfg_attr(mobile, tauri::mobile_entry_point)]
#[allow(clippy::too_many_lines)] // the managed state and one handler listing every command
pub fn run() {
    install_panic_hook();
    let close_guard = close_guard::CloseGuard::<tauri::Wry>::native();
    #[cfg(unix)]
    let signal_guard = close_guard.clone();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            // No program path or argument vector for a harness request
            // ever crosses IPC (docs/spike-log.md § IPC contract): this is
            // the one place a real path lives, resolved once here and
            // fixed for the supervisor's whole lifetime, not carried by
            // any command argument.
            //
            // Managed directly, with no outer `Mutex`: `TokioProcessSupervisor`
            // is itself a cheap `Clone` handle over shared state, and every
            // command clones it rather than locking a single shared value
            // for its whole call -- wrapping it in a `Mutex` here would
            // serialize every command behind whichever one happened to be
            // running a multi-second `stop` (`ipc::commands::with_supervisor`).
            let launcher = tauri::process::current_binary(&app.env())?;
            app.manage(TokioProcessSupervisor::with_demo_launcher(launcher));

            // The approval store's path is never logged, at any level: it
            // is never itself IPC output (`docs/spike-log.md` § IPC
            // contract), and the device log below keeps every event it
            // writes on disk.
            let store_dir = app.path().app_local_data_dir()?;
            // The device log (`crate::device_log`) is installed as soon as
            // its directory is known, and the records sent through the `log`
            // crate, as Tauri and its dependencies send theirs, are bridged
            // into it at the same level. Events and records emitted before
            // this point (the panic hook's report of a panic before `setup`
            // runs, anything logged while the builder starts) have no
            // subscriber and are dropped. A log that cannot be opened leaves
            // the app running without one; the reason, which names no path,
            // goes to stderr.
            if let Err(error) = device_log::install(&store_dir) {
                let _ = writeln!(std::io::stderr(), "omnifrons: no device log: {error}");
            }
            tracing::debug!("opening the approval store");
            // The publication surface's device paths -- the product work
            // area and the asset roots -- sit under the same directory
            // (HAP-001 D1, D8; `docs/spike-log.md` § Slice 5b) and are
            // re-checked at every use, never opened here.
            app.manage(PublicationState::under(&store_dir));
            // The per-run harness logs sit under the same directory
            // (`crate::harness_log`); a failure to create it is reported per
            // run, never fatal.
            app.manage(harness_log::HarnessLogs(harness_log::HarnessLogDir::open(
                &store_dir,
            )));
            // The same-device switch's sealed checkpoints sit beside them
            // (`crate::ipc::switch`); the directory is created owner-only
            // on the first save, so a failure is reported per switch.
            app.manage(SwitchCheckpoints(
                omnifrons_adapters::FsCheckpointStore::under(&store_dir),
            ));
            // The portable-work handoff's store sits beside them too
            // (`crate::ipc::handoff`), created owner-only on the first
            // record; Git is located on the first handoff command, so a
            // device without Git still starts.
            app.manage(handoff_state::HandoffShellState::under(&store_dir));
            // The Markdown vault's device configuration sits in the same
            // directory (`crate::vault_state`). It is read here and the
            // diagnostic of a configured vault starts at the end of setup,
            // so a stored vault is `checking`, and the gated handoff
            // commands are refused, until it answers.
            app.manage(VaultState::open(&store_dir));
            // The Proton Drive provider's device configuration sits beside
            // it (`crate::provider_state`): the approved binary's approval
            // id and path, read on use and never sent over IPC.
            app.manage(ProviderSetup::under(&store_dir));
            // The Engram Git Sync profile's device configuration sits
            // beside it (`crate::memory_state`): the memory repository,
            // the Engram project and the approved binary's approval.
            app.manage(MemorySetup::under(&store_dir));
            // The latest adapter run's wire frames, in memory only
            // (`crate::kept_run`).
            app.manage(kept_run::KeptRuns::default());
            // The latest agent run end (RSP-001 S5), in memory only.
            app.manage(std::sync::Arc::new(RunEndClock::default()));
            app.manage(ExecutableState::open(store_dir)?);

            // The closed, built-in adapter catalog and the single active-
            // workspace slot (`docs/spike-log.md` § Slice 3).
            app.manage(AdapterState::new());

            // The outbox surface: policy store, run-subdirectory preparer,
            // inventory, and the bounded per-run table
            // (`docs/spike-log.md` § Slice 5).
            app.manage(OutboxState::new());

            // The wrong-root surface: the findings of the most recent
            // scan for the active workspace, recomputed and never
            // persisted (`docs/spike-log.md` § Slice 5d).
            app.manage(std::sync::Arc::new(WrongRootState::new()));

            // The startup diagnostic of the vault, off the setup thread:
            // the app does not wait for it (`ipc::vault::start_startup_check`).
            ipc::vault::start_startup_check(app.handle());

            // Linux: the main window comes back by itself when its web
            // process dies, a bounded number of times (`crate::web_process`).
            #[cfg(target_os = "linux")]
            web_process::watch_main_window(app)?;

            // SIGTERM, SIGHUP and SIGINT end the app in order, once the
            // supervisor is managed (`crate::close_guard`).
            #[cfg(unix)]
            {
                let handle = app.handle().clone();
                signal_guard.watch_signals(move || ShellRuns::from_app(&handle));
            }

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            shell_health,
            harness_spawn,
            harness_stop,
            harness_send_input,
            harness_observe,
            harness_kept_run,
            harness_attach,
            executable_pick_and_probe,
            executable_approve,
            executable_revoke,
            approvals_list,
            workspace_pick,
            workspace_current,
            adapters_list,
            outbox_status,
            candidates_list,
            artifact_approve,
            artifact_publish,
            publications_list,
            artifact_retry_upload,
            artifact_hydrate,
            provider_status,
            provider_pick_and_probe,
            provider_approve,
            memory_status,
            memory_configure,
            memory_pick_and_probe,
            memory_approve,
            memory_publish,
            memory_receive,
            guidance_status,
            guidance_preview,
            guidance_apply,
            guidance_remove,
            guidance_snapshots,
            guidance_pin,
            guidance_restore,
            wrongroot_status,
            wrongroot_scan,
            misplaced_list,
            misplaced_remedy,
            catalog_repair_preview,
            catalog_repair,
            recovery_list,
            recovery_approve,
            definition_status,
            definition_verify,
            definition_preview,
            definition_apply,
            definition_create_fields,
            definition_create_preview,
            definition_create_apply,
            definition_switch_check,
            definition_hosts,
            switch_prepare,
            switch_restart,
            switch_cancel,
            switch_list_pending,
            handoff_prepare,
            handoff_approve,
            handoff_consent_check,
            handoff_consent_grant,
            handoff_confirm_public_remote,
            handoff_publish,
            handoff_cancel,
            handoff_list_sent,
            handoff_list_claimed,
            handoff_list_remote,
            handoff_receive_preview,
            handoff_claim,
            handoff_cleanup_stale,
            handoff_resume_prepare,
            handoff_resume_start,
            handoff_resume_cancel,
            handoff_resume_release_preview,
            handoff_resume_release,
            handoff_discard_unreadable,
            vault_pick,
            vault_status,
            vault_check,
        ])
        .build(tauri::generate_context!())
        .expect("error while running the Omnifrons Tauri application")
        // Tauri exits the process without dropping managed state, so the
        // supervisor's children are ended here: a close with a live run
        // asks first, and every exit shuts the supervisor down (S18).
        .run(move |app, event| close_guard.on_run_event(app, &event, || ShellRuns::from_app(app)));
}

/// The supervised runs as the close path sees them (`crate::close_guard`):
/// the supervisor's children, and the adapter runs with their launch slot
/// and logs.
#[derive(Clone)]
struct ShellRuns {
    supervisor: TokioProcessSupervisor,
    runs: adapter_state::RunTracker,
}

impl ShellRuns {
    /// `None` until setup has managed both.
    fn from_app<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Option<Self> {
        Some(Self {
            supervisor: app.try_state::<TokioProcessSupervisor>()?.inner().clone(),
            runs: app.try_state::<AdapterState>()?.runs.clone(),
        })
    }
}

impl close_guard::SupervisedRuns for ShellRuns {
    fn close_gate(&self) -> close_guard::Live {
        let (starting, running) = self.runs.shut_gate(|| self.supervisor.live_count());
        close_guard::Live { running, starting }
    }

    #[cfg(unix)]
    fn shut_gate(&self) {
        self.runs.shut_gate(|| 0);
    }

    fn open_gate(&self) {
        self.runs.open_gate();
    }

    fn running(&self) -> Vec<omnifrons_app::ProcessId> {
        self.supervisor.running_ids()
    }

    fn stop(
        &self,
        id: omnifrons_app::ProcessId,
        deadline: std::time::Duration,
    ) -> Result<omnifrons_app::ProcessTerminalState, omnifrons_app::SupervisorError> {
        omnifrons_app::ProcessSupervisor::stop(&mut self.supervisor.clone(), id, deadline)
    }

    fn launching(&self) -> usize {
        self.runs.launching()
    }

    /// Each adapter run's forwarder writes its log's state line and then
    /// records the run finished (`ipc::commands::forward_adapter_output`).
    fn wait_logged(&self, timeout: std::time::Duration) -> bool {
        self.runs.wait_logged(timeout)
    }

    /// The supervisor's shutdown, then the device log's final flush, at
    /// most [`device_log::FINAL_FLUSH`]: the last step of every exit. No
    /// step before it waits for the log (`crate::device_log`).
    fn shut_down(&self) {
        self.supervisor.shutdown();
        device_log::flush_within(device_log::FINAL_FLUSH);
    }
}

/// Installs a process-wide panic hook that logs every panic through
/// `tracing` (thread, location, message) and then calls the previous hook,
/// so the default stderr report stays. Tauri never settles the promise of
/// an async command whose future panics, so without this a panic inside a
/// command left no trace at all (#185).
fn install_panic_hook() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        guarded_panic_report(
            || {
                let thread = std::thread::current();
                let panic_message = info
                    .payload()
                    .downcast_ref::<&str>()
                    .copied()
                    .or_else(|| info.payload().downcast_ref::<String>().map(String::as_str))
                    .unwrap_or("non-string panic payload");
                tracing::error!(
                    thread = thread.name().unwrap_or("unnamed"),
                    location = %info
                        .location()
                        .map_or_else(|| "unknown".to_string(), ToString::to_string),
                    panic_message,
                    "panic"
                );
                // On disk before the panic unwinds, unless the file stalls.
                device_log::flush_within(device_log::FINAL_FLUSH);
            },
            || previous(info),
        );
    }));
}

thread_local! {
    /// Set while this thread is inside the panic hook's logging.
    static IN_PANIC_HOOK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `log` and then `previous`, so a failing logger never replaces the
/// panic being reported: a panic inside `log` (a subscriber that panics) is
/// caught, and a panic raised while this thread is already inside the hook
/// skips `log` instead of recursing. A panic escaping a hook aborts the
/// process, which would turn one task's panic into a crash.
fn guarded_panic_report(log: impl FnOnce(), previous: impl FnOnce()) {
    let nested = IN_PANIC_HOOK.with(|flag| flag.replace(true));
    if !nested {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(log));
        IN_PANIC_HOOK.with(|flag| flag.set(false));
    }
    previous();
}

#[cfg(test)]
mod tests {
    use super::guarded_panic_report;
    use std::cell::Cell;

    /// A logger that panics must not stop the previous hook or unwind out.
    #[test]
    fn a_panicking_logger_still_runs_the_previous_hook() {
        let previous_ran = Cell::new(false);
        let logger_panic: fn() = || std::panic::resume_unwind(Box::new("subscriber failed"));
        guarded_panic_report(logger_panic, || previous_ran.set(true));
        assert!(previous_ran.get());
    }

    /// A panic raised inside the logging skips the nested log and still
    /// reaches the previous hook, without recursing.
    #[test]
    fn a_nested_report_skips_the_log_and_runs_the_previous_hook() {
        let nested_logged = Cell::new(false);
        let nested_previous = Cell::new(false);
        guarded_panic_report(
            || {
                guarded_panic_report(|| nested_logged.set(true), || nested_previous.set(true));
            },
            || {},
        );
        assert!(!nested_logged.get());
        assert!(nested_previous.get());
    }

    /// The flag is cleared afterwards: a later report logs again.
    #[test]
    fn the_guard_is_released_after_each_report() {
        let logged = Cell::new(0);
        guarded_panic_report(|| logged.set(logged.get() + 1), || {});
        guarded_panic_report(|| logged.set(logged.get() + 1), || {});
        assert_eq!(logged.get(), 2);
    }
}
