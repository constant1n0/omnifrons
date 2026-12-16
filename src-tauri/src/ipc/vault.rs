//! The Markdown vault's IPC commands (`vault_pick`, `vault_status`,
//! `vault_check`) and the gate the handoff commands that create, apply or
//! resume a handoff run first ([`require_usable`]); the state they share is
//! `crate::vault_state` and `docs/spike-log.md` § Vault diagnostics.
//!
//! The vault logic is in plain functions over the managed states
//! ([`register`], [`run_check_signalled`], [`gate_error`]), so it is tested without a
//! Tauri runtime; each command is a thin wrapper that fetches the states.
//! No answer or log line carries the vault's path other than
//! [`VaultDto::display_path`]; the blocking notes cross as vault-relative
//! paths, for the renderer to show as plain text.

use std::path::Path;

use omnifrons_adapters::git_cli::GitCliOptions;
use omnifrons_adapters::{FsVaultInventory, GitCli};
use omnifrons_app::WorkspaceRoot;
use omnifrons_app::vault::{VaultInventoryPort, VaultRoot, VaultRootError};
use omnifrons_app::work_area::WorkAreaRoot;
use tauri::{AppHandle, Manager as _};
use tauri_plugin_dialog::DialogExt as _;

use crate::adapter_state::AdapterState;
use crate::ipc::commands::{run_blocking, task_panicked};
use crate::ipc::dto::{ShellError, ShellErrorCode, VaultDto};
use crate::publication_state::PublicationState;
use crate::vault_state::{
    GateRefusal, Unavailable, VaultConfigError, VaultState, VaultStatus, diagnose_vault,
};

/// The refusal of a gated command: the vault's state says why. The
/// sentences name no path.
pub(crate) fn gate_error(refusal: GateRefusal) -> ShellError {
    let message = match refusal {
        GateRefusal::Checking => "the vault is being checked; try again once the check ends",
        GateRefusal::Blocked => {
            "the vault has notes that are cloud-only or unreadable, or its listing is incomplete; \
             fix them and check the vault again"
        }
        GateRefusal::Unavailable(_) => {
            "the vault cannot be checked; fix it or choose another vault, then check again"
        }
    };
    ShellError::new(ShellErrorCode::VaultBlocked, message)
}

/// The refusal for a location the vault may not have.
fn root_refused(error: VaultRootError) -> ShellError {
    let (code, message) = match error {
        VaultRootError::Unusable => (
            ShellErrorCode::VaultUnusable,
            "that folder cannot be used as the vault",
        ),
        VaultRootError::InsideWorkspace => (
            ShellErrorCode::VaultInsideWorkspace,
            "the vault cannot be inside a workspace",
        ),
        VaultRootError::InsideWorkArea => (
            ShellErrorCode::VaultInsideWorkArea,
            "the vault cannot be inside the product work area",
        ),
        VaultRootError::ContainsWorkspace => (
            ShellErrorCode::VaultContainsWorkspace,
            "the vault cannot contain a workspace",
        ),
        VaultRootError::ContainsWorkArea => (
            ShellErrorCode::VaultContainsWorkArea,
            "the vault cannot contain the product work area",
        ),
    };
    ShellError::new(code, message)
}

/// Validate `candidate` as the vault against the active workspace and the
/// work area, then make it the vault.
///
/// # Errors
///
/// `vault-unusable`, `vault-inside-workspace`, `vault-inside-work-area`,
/// `vault-contains-workspace`, `vault-contains-work-area`,
/// `work-area-invalid` (the work area cannot be checked, so the vault
/// cannot be validated against it) and `vault-config-unavailable`; nothing
/// is stored and the earlier vault stands.
pub(crate) fn register(
    vault: &VaultState,
    candidate: &Path,
    workspace: Option<&WorkspaceRoot>,
    work_area: &Path,
) -> Result<(), ShellError> {
    let workspaces: Vec<&WorkspaceRoot> = workspace.into_iter().collect();
    WorkAreaRoot::check_configured(work_area, &workspaces).map_err(|error| {
        tracing::debug!(%error, "the product work area could not be checked for the vault");
        ShellError::new(
            ShellErrorCode::WorkAreaInvalid,
            "the product work area could not be used, so the vault cannot be validated",
        )
    })?;
    let root = VaultRoot::new(candidate, &workspaces, work_area).map_err(root_refused)?;
    vault.configure(&root).map_err(|error| match error {
        VaultConfigError::NotStorable => root_refused(VaultRootError::Unusable),
        VaultConfigError::Unreadable
        | VaultConfigError::Corrupt
        | VaultConfigError::WriteFailed => ShellError::new(
            ShellErrorCode::VaultConfigUnavailable,
            "the vault could not be saved to the app configuration",
        ),
    })
}

/// The signal a walk's thread gives once it has decided whether a walk
/// starts, so the command that spawned it can answer without waiting for
/// the walk ([`start_check`]).
pub(crate) struct CheckStarted(std::sync::mpsc::Sender<()>);

impl CheckStarted {
    fn notify(self) {
        // The receiver is gone only when its command stopped waiting.
        let _ = self.0.send(());
    }
}

/// Run one diagnostic of the configured vault and record its answer, giving
/// `started` its signal right after the first walk is begun (or refused by
/// the rules), before any directory is read.
///
/// With no vault configured, while a walk is still inside its deadline, or
/// at the cap of running walks ([`crate::vault_state::MAX_VAULT_WALKS`],
/// abandoned ones included), nothing starts and the state as it is now is
/// returned. A walk past its deadline is abandoned, not cancelled: another
/// may start beside it, and its answer still counts. When a walk ends and
/// the vault is still unanswered with no walk of its own (it was picked
/// while another vault's walk ran, or at the cap), the same thread walks
/// it, so a pick is never left unchecked. A panic in a walk is recorded by
/// the run's drop. The rules are in the `crate::vault_state` module docs.
pub(crate) fn run_check_signalled(
    vault: &VaultState,
    workspace: Option<&WorkspaceRoot>,
    work_area: &Path,
    inventory: &dyn VaultInventoryPort,
    started: Option<CheckStarted>,
) -> VaultStatus {
    let first = vault.begin_check();
    if let Some(started) = started {
        started.notify();
    }
    let Some(mut run) = first else {
        return vault.current(workspace, work_area);
    };
    loop {
        let status = diagnose_vault(run.path(), workspace, work_area, inventory);
        let (answer, follow_up) = run.finish_with_follow_up(status);
        if !follow_up {
            return answer;
        }
        match vault.begin_check() {
            Some(next) => run = next,
            None => return answer,
        }
    }
}

/// Start a check without waiting for it: `spawn` runs the walk on its own
/// thread, handing it the [`CheckStarted`] to pass to
/// [`run_check_signalled`], and this returns once the walk has begun (or the
/// rules started none, or the thread died before deciding), never when it
/// ends. The caller then reads the state as it is: `checking` when a walk
/// was begun.
pub(crate) fn start_check(spawn: impl FnOnce(CheckStarted)) {
    let (sender, receiver) = std::sync::mpsc::channel();
    spawn(CheckStarted(sender));
    // `Err` means the walk's thread ended without signalling: nothing to wait for.
    let _ = receiver.recv();
}

/// The vault's state as the renderer sees it, re-validated first.
pub(crate) fn vault_dto(
    vault: &VaultState,
    workspace: Option<&WorkspaceRoot>,
    work_area: &Path,
) -> VaultDto {
    let status = vault.current(workspace, work_area);
    VaultDto::new(vault.path().as_deref(), &status)
}

/// The real inventory: Git is located now, for a vault that is a Git
/// repository (its ignore rules, S5); a device without a usable Git lists
/// such a vault as unavailable rather than guess.
fn real_inventory() -> FsVaultInventory {
    FsVaultInventory::new(GitCli::locate(GitCliOptions::default()).ok())
}

/// The active workspace of `app`'s shell state, if any.
fn active_workspace(app: &AppHandle) -> Option<WorkspaceRoot> {
    crate::lock_recovery::lock(
        &app.state::<AdapterState>().active_workspace,
        "active_workspace",
    )
    .clone()
}

/// The vault state as the renderer sees it now: a clear vault is
/// re-validated against the filesystem, so call it on a blocking thread.
fn current_dto(app: &AppHandle) -> VaultDto {
    let workspace = active_workspace(app);
    let publication = app.state::<PublicationState>();
    vault_dto(
        &app.state::<VaultState>(),
        workspace.as_ref(),
        &publication.work_area,
    )
}

/// The vault state as last recorded, with no filesystem access: what a read
/// answers when its blocking task panicked.
fn recorded_dto(app: &AppHandle) -> VaultDto {
    let vault = app.state::<VaultState>();
    VaultDto::new(vault.path().as_deref(), &vault.recorded())
}

/// Run a diagnostic of the vault now, on the calling (blocking) thread,
/// signalling `started` once the walk has begun. Only the state token is
/// logged: never a path or a note name.
fn walk_now(app: &AppHandle, started: Option<CheckStarted>) {
    let workspace = active_workspace(app);
    let publication = app.state::<PublicationState>();
    let vault = app.state::<VaultState>();
    run_check_signalled(
        &vault,
        workspace.as_ref(),
        &publication.work_area,
        &real_inventory(),
        started,
    );
    let dto = vault_dto(&vault, workspace.as_ref(), &publication.work_area);
    tracing::debug!(state = ?dto.state, notes = dto.total_notes, "the vault was checked");
}

/// Start a diagnostic of the vault on its own blocking thread and return
/// once it has begun, never when it ends: the answer is the vault's state
/// now (`checking` when a walk was begun, else the state the rules left),
/// and the walk's result is read later with `vault_status`. Call it on a
/// blocking thread: reading a clear vault's state touches the filesystem.
fn start_walk(app: &AppHandle) -> VaultDto {
    start_check(|started| {
        let walk_app = app.clone();
        tauri::async_runtime::spawn_blocking(move || walk_now(&walk_app, Some(started)));
    });
    current_dto(app)
}

/// Start the startup diagnostic of a configured vault on a blocking
/// thread, without delaying the app: the vault stays `checking` (so the
/// gated commands are refused) until it answers, and the renderer reads the
/// answer with `vault_status`.
pub(crate) fn start_startup_check(app: &AppHandle) {
    if app.state::<VaultState>().path().is_none() {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        walk_now(&app, None);
    });
}

/// Refuse a vault feature or a handoff command that creates, applies or
/// resumes a handoff while the vault is anything but `not-configured` or
/// `clear` (S3). The first statement of each such command.
///
/// A `clear` vault is re-validated against the filesystem, so the gate runs
/// on a blocking thread and never stalls the async executor; a gate whose
/// task panicked refuses (`unavailable`/`check-failed`), never lets the
/// command through.
///
/// # Errors
///
/// `vault-blocked`.
pub(crate) async fn require_usable(app: &AppHandle) -> Result<(), ShellError> {
    let gate_app = app.clone();
    run_blocking(
        || gate_error(GateRefusal::Unavailable(Unavailable::CheckFailed)),
        move || {
            let workspace = active_workspace(&gate_app);
            let publication = gate_app.state::<PublicationState>();
            gate_app
                .state::<VaultState>()
                .gate(workspace.as_ref(), &publication.work_area)
                .map_err(gate_error)
        },
    )
    .await?
}

/// Open the native folder picker and make the folder chosen the user's
/// vault (S2), then start its check and return at once with the state it is
/// in (`checking`): the walk runs on its own thread and its result is read
/// with `vault_status`. Run on a blocking thread like `workspace_pick`:
/// `blocking_pick_folder` would deadlock on the async executor's own thread.
///
/// # Errors
///
/// `no-vault-selected` when the dialog returned nothing,
/// `vault-picker-unavailable` when the picker's task, or the task that
/// registers the folder, panicked (no write was attempted),
/// [`register`]'s codes otherwise. The earlier vault stands on any error.
#[tauri::command]
pub async fn vault_pick(app: AppHandle) -> Result<VaultDto, ShellError> {
    let dialog_app = app.clone();
    let picked = run_blocking(
        task_panicked(
            ShellErrorCode::VaultPickerUnavailable,
            "the folder picker could not be shown",
        ),
        move || dialog_app.dialog().file().blocking_pick_folder(),
    )
    .await?;
    let no_vault = || ShellError::new(ShellErrorCode::NoVaultSelected, "no folder was selected");
    let candidate = picked
        .ok_or_else(no_vault)?
        .into_path()
        .map_err(|_| no_vault())?;
    let work_app = app.clone();
    run_blocking(
        task_panicked(
            ShellErrorCode::VaultPickerUnavailable,
            "the vault could not be registered",
        ),
        move || {
            let workspace = active_workspace(&work_app);
            let publication = work_app.state::<PublicationState>();
            register(
                &work_app.state::<VaultState>(),
                &candidate,
                workspace.as_ref(),
                &publication.work_area,
            )?;
            Ok(start_walk(&work_app))
        },
    )
    .await?
}

/// The vault and its state, without running a diagnostic: the renderer
/// reads it at startup, while a check runs and when the window regains
/// focus. Never fails: a read whose task panicked answers the state as
/// recorded. A `clear` vault is re-validated against the filesystem, so the
/// read runs on a blocking thread.
#[tauri::command]
pub async fn vault_status(app: AppHandle) -> VaultDto {
    let fallback_app = app.clone();
    run_blocking(
        move || recorded_dto(&fallback_app),
        move || current_dto(&app),
    )
    .await
    .unwrap_or_else(|dto| dto)
}

/// Start a check of the vault and answer at once with the state it is in:
/// the way out of a blocked vault (S3), except for an unreadable stored
/// configuration, which has no path to check and only picking a vault again
/// replaces. The walk runs on its own blocking thread, so a walk stalled on
/// the filesystem never holds this command: the answer is `checking` when a
/// walk was started, else the state as it is (a walk is still inside its
/// deadline, the cap of running walks is reached, or no vault is
/// configured), and the renderer reads the result with `vault_status`. A
/// check whose task panicked answers the state as recorded, never an error
/// that hides it.
#[tauri::command]
pub async fn vault_check(app: AppHandle) -> VaultDto {
    let fallback_app = app.clone();
    run_blocking(
        move || recorded_dto(&fallback_app),
        move || start_walk(&app),
    )
    .await
    .unwrap_or_else(|dto| dto)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use omnifrons_app::WorkspaceRoot;
    use omnifrons_app::vault::{VaultInventoryError, VaultInventoryPort, VaultListing, VaultRoot};
    use omnifrons_domain::handoff::manifest::RepoPath;
    use omnifrons_domain::vault::{MarkdownEntry, MarkdownState};

    use super::{gate_error, register, run_check_signalled, start_check, vault_dto};
    use crate::ipc::dto::{ShellErrorCode, VaultStateTag, VaultUnavailableTag};
    use crate::vault_state::{
        GateRefusal, MAX_VAULT_WALKS, Unavailable, VAULT_CONFIG_FILE, VaultState, VaultStatus,
    };

    /// One check on the calling thread, with no start signal.
    fn run_check(
        vault: &VaultState,
        workspace: Option<&WorkspaceRoot>,
        work_area: &std::path::Path,
        inventory: &dyn VaultInventoryPort,
    ) -> VaultStatus {
        run_check_signalled(vault, workspace, work_area, inventory, None)
    }

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "omnifrons-vault-ipc-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path).expect("scratch");
            Self(path.canonicalize().expect("canonical"))
        }

        fn dir(&self, name: &str) -> PathBuf {
            let path = self.0.join(name);
            std::fs::create_dir_all(&path).expect("directory");
            path
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// The listing the diagnostic reads, changeable between checks.
    struct Notes(std::sync::Mutex<Vec<MarkdownEntry>>);

    impl Notes {
        fn new(entries: Vec<MarkdownEntry>) -> Self {
            Self(std::sync::Mutex::new(entries))
        }
    }

    impl VaultInventoryPort for Notes {
        fn list(&self, _root: &VaultRoot) -> Result<VaultListing, VaultInventoryError> {
            Ok(VaultListing {
                entries: self.0.lock().expect("notes").clone(),
                incomplete: None,
            })
        }
    }

    fn cloud_only(path: &str) -> MarkdownEntry {
        MarkdownEntry {
            path: RepoPath::new(path).expect("path"),
            state: MarkdownState::CloudOnly,
        }
    }

    struct Setup {
        scratch: TestDir,
        vault_dir: PathBuf,
        app_data: PathBuf,
        work_area: PathBuf,
        workspace: WorkspaceRoot,
    }

    fn setup() -> Setup {
        let scratch = TestDir::new();
        let vault_dir = scratch.dir("vault");
        let app_data = scratch.dir("app-data");
        let workspace = WorkspaceRoot::new(scratch.dir("workspace")).expect("workspace");
        let work_area = scratch.0.join("work-area");
        Setup {
            scratch,
            vault_dir,
            app_data,
            work_area,
            workspace,
        }
    }

    fn stored(setup: &Setup) -> Option<String> {
        std::fs::read_to_string(setup.app_data.join(VAULT_CONFIG_FILE)).ok()
    }

    // ---- Registration (S2) ------------------------------------------------------

    /// S2: a folder outside every workspace and the work area becomes the
    /// vault: stored, and `checking` until a diagnostic answers.
    #[test]
    fn a_valid_folder_is_stored_as_the_vault() {
        let s = setup();
        let vault = VaultState::open(&s.app_data);
        register(&vault, &s.vault_dir, Some(&s.workspace), &s.work_area).expect("register");
        assert_eq!(vault.path(), Some(s.vault_dir.clone()));
        assert_eq!(vault.recorded(), VaultStatus::Checking);
        let text = stored(&s).expect("stored");
        let value: serde_json::Value = serde_json::from_str(&text).expect("json");
        assert_eq!(value["schema"], "omnifrons.vault-config/1");
        assert_eq!(value["path"], s.vault_dir.to_str().expect("utf-8"));
    }

    /// S2 "Se rechaza si cae dentro de un espacio de trabajo", and each other
    /// refusal of the vault location: its own typed code, nothing stored,
    /// the earlier vault (here none) unchanged.
    #[test]
    fn each_refused_location_has_its_own_code_and_stores_nothing() {
        let s = setup();
        let vault = VaultState::open(&s.app_data);
        let inside = s.workspace.path().join("notes");
        std::fs::create_dir(&inside).expect("dir");
        let holder = s.scratch.dir("holder");
        let holder_work_area = holder.join("work-area");
        // A directory can be chosen as the vault only when it exists.
        std::fs::create_dir(&s.work_area).expect("work area");
        let cases: [(&str, PathBuf, PathBuf, ShellErrorCode); 5] = [
            (
                "inside a workspace",
                inside,
                s.work_area.clone(),
                ShellErrorCode::VaultInsideWorkspace,
            ),
            (
                "inside the work area",
                s.work_area.clone(),
                s.work_area.clone(),
                ShellErrorCode::VaultInsideWorkArea,
            ),
            (
                "holding a workspace",
                s.scratch.0.clone(),
                s.work_area.clone(),
                ShellErrorCode::VaultContainsWorkspace,
            ),
            (
                "holding the work area",
                holder.clone(),
                holder_work_area,
                ShellErrorCode::VaultContainsWorkArea,
            ),
            (
                "not there",
                s.scratch.0.join("missing"),
                s.work_area.clone(),
                ShellErrorCode::VaultUnusable,
            ),
        ];
        for (label, candidate, work_area, code) in cases {
            // The work area must exist for the check to open it.
            let workspace = if code == ShellErrorCode::VaultContainsWorkArea {
                None
            } else {
                Some(&s.workspace)
            };
            let refused = register(&vault, &candidate, workspace, &work_area).expect_err(label);
            assert_eq!(refused.code, code, "{label}");
            assert!(
                !refused.message.contains('/'),
                "{label}: {}",
                refused.message
            );
            assert_eq!(vault.recorded(), VaultStatus::NotConfigured, "{label}");
            assert_eq!(stored(&s), None, "{label}: nothing is stored");
        }
    }

    /// Issue #268: a vault registration and a vault check leave the product
    /// work area absent when it did not exist.
    #[test]
    fn registering_and_checking_a_vault_create_no_work_area() {
        let s = setup();
        let vault = VaultState::open(&s.app_data);
        register(&vault, &s.vault_dir, Some(&s.workspace), &s.work_area).expect("register");
        assert!(!s.work_area.exists(), "registration created the work area");
        let notes = Notes::new(Vec::new());
        let status = run_check(&vault, Some(&s.workspace), &s.work_area, &notes);
        assert_eq!(status, VaultStatus::Clear);
        let dto = vault_dto(&vault, Some(&s.workspace), &s.work_area);
        assert_eq!(dto.state, VaultStateTag::Clear);
        assert!(!s.work_area.exists(), "a check created the work area");
    }

    /// A refused pick keeps the vault that was configured.
    #[test]
    fn a_refused_pick_keeps_the_earlier_vault() {
        let s = setup();
        let vault = VaultState::open(&s.app_data);
        register(&vault, &s.vault_dir, Some(&s.workspace), &s.work_area).expect("register");
        let before = stored(&s);
        let inside = s.workspace.path().join("notes");
        std::fs::create_dir(&inside).expect("dir");
        register(&vault, &inside, Some(&s.workspace), &s.work_area).expect_err("refused");
        assert_eq!(vault.path(), Some(s.vault_dir.clone()));
        assert_eq!(stored(&s), before);
    }

    /// A work area that cannot be opened (it resolves inside the workspace)
    /// refuses the pick as `work-area-invalid`: the vault cannot be
    /// validated against it.
    #[test]
    fn an_unusable_work_area_refuses_the_pick() {
        let s = setup();
        let vault = VaultState::open(&s.app_data);
        let work_area = s.workspace.path().join("work-area");
        let refused =
            register(&vault, &s.vault_dir, Some(&s.workspace), &work_area).expect_err("refused");
        assert_eq!(refused.code, ShellErrorCode::WorkAreaInvalid);
        assert_eq!(stored(&s), None);
    }

    /// A configuration that cannot be written refuses the pick.
    #[test]
    fn an_unwritable_configuration_refuses_the_pick() {
        let s = setup();
        let vault = VaultState::open(&s.app_data);
        let temp = s
            .app_data
            .join(format!(".{VAULT_CONFIG_FILE}.{}.tmp", std::process::id()));
        std::fs::create_dir(&temp).expect("blocking directory");
        std::fs::write(temp.join("keep"), b"x").expect("non-empty");
        let refused =
            register(&vault, &s.vault_dir, Some(&s.workspace), &s.work_area).expect_err("refused");
        assert_eq!(refused.code, ShellErrorCode::VaultConfigUnavailable);
        assert_eq!(vault.recorded(), VaultStatus::NotConfigured);
    }

    // ---- Checks (S3) --------------------------------------------------------------

    /// S3 "Al arrancar muestra un aviso bloqueante con la lista de
    /// archivos": a stored vault starts `checking`, the startup diagnostic
    /// answers `blocked` with the notes, and the DTO lists them.
    #[test]
    fn the_startup_diagnostic_answers_with_the_blocking_notes() {
        let s = setup();
        {
            let vault = VaultState::open(&s.app_data);
            register(&vault, &s.vault_dir, Some(&s.workspace), &s.work_area).expect("register");
        }
        // A new run of the app: the stored vault is `checking`.
        let vault = VaultState::open(&s.app_data);
        let dto = vault_dto(&vault, None, &s.work_area);
        assert_eq!(dto.state, VaultStateTag::Checking);
        let notes = Notes::new(vec![cloud_only("a/cloud.md")]);
        let status = run_check(&vault, None, &s.work_area, &notes);
        assert!(matches!(status, VaultStatus::Blocked { .. }), "{status:?}");
        let dto = vault_dto(&vault, None, &s.work_area);
        assert_eq!(dto.state, VaultStateTag::Blocked);
        assert_eq!(dto.notes.len(), 1);
        assert_eq!(dto.notes[0].path, "a/cloud.md");
        assert_eq!(dto.total_notes, 1);
    }

    /// S3 "vuelvas a comprobar": the re-check clears a blocked vault once the
    /// notes are local, and not before.
    #[test]
    fn the_recheck_clears_a_blocked_vault_once_it_is_fixed() {
        let s = setup();
        let vault = VaultState::open(&s.app_data);
        register(&vault, &s.vault_dir, Some(&s.workspace), &s.work_area).expect("register");
        let notes = Notes::new(vec![cloud_only("a.md")]);
        assert!(matches!(
            run_check(&vault, Some(&s.workspace), &s.work_area, &notes),
            VaultStatus::Blocked { .. }
        ));
        assert!(
            matches!(
                run_check(&vault, Some(&s.workspace), &s.work_area, &notes),
                VaultStatus::Blocked { .. }
            ),
            "still blocked while nothing changed"
        );
        notes.0.lock().expect("notes").clear();
        assert_eq!(
            run_check(&vault, Some(&s.workspace), &s.work_area, &notes),
            VaultStatus::Clear
        );
        assert_eq!(
            vault_dto(&vault, Some(&s.workspace), &s.work_area).state,
            VaultStateTag::Clear
        );
    }

    /// With no vault configured a check runs nothing and answers
    /// `not-configured`.
    #[test]
    fn a_check_with_no_vault_answers_not_configured() {
        let s = setup();
        let vault = VaultState::open(&s.app_data);
        let notes = Notes::new(vec![cloud_only("a.md")]);
        assert_eq!(
            run_check(&vault, None, &s.work_area, &notes),
            VaultStatus::NotConfigured
        );
        let dto = vault_dto(&vault, None, &s.work_area);
        assert_eq!(dto.state, VaultStateTag::NotConfigured);
        assert_eq!(dto.display_path, None);
    }

    /// A workspace picked over a clear vault shows as unavailable on the
    /// next read, with the path still shown for display.
    #[test]
    fn a_workspace_picked_over_a_clear_vault_makes_it_unavailable() {
        let s = setup();
        let vault = VaultState::open(&s.app_data);
        register(&vault, &s.vault_dir, Some(&s.workspace), &s.work_area).expect("register");
        run_check(
            &vault,
            Some(&s.workspace),
            &s.work_area,
            &Notes::new(Vec::new()),
        );
        let over = WorkspaceRoot::new(s.vault_dir.clone()).expect("workspace");
        let dto = vault_dto(&vault, Some(&over), &s.work_area);
        assert_eq!(dto.state, VaultStateTag::Unavailable);
        assert_eq!(
            vault.recorded(),
            VaultStatus::Unavailable(Unavailable::InsideWorkspace)
        );
        assert_eq!(dto.display_path.as_deref(), s.vault_dir.to_str());
    }

    // ---- The check deadline and the single walk --------------------------------------

    /// A listing that blocks until released and counts how often it was
    /// asked, so a test can hold a walk open without sleeping.
    struct Stalled {
        started: std::sync::mpsc::Sender<()>,
        release: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
        calls: std::sync::atomic::AtomicUsize,
    }

    impl VaultInventoryPort for Stalled {
        fn list(&self, _root: &VaultRoot) -> Result<VaultListing, VaultInventoryError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.started.send(()).expect("test is listening");
            self.release
                .lock()
                .expect("release")
                .recv()
                .expect("test releases the walk");
            Ok(VaultListing::default())
        }
    }

    /// The stalled listing, with the channel ends the test drives it by.
    fn stalled() -> (
        Stalled,
        std::sync::mpsc::Receiver<()>,
        std::sync::mpsc::Sender<()>,
    ) {
        let (started, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release) = std::sync::mpsc::channel();
        (
            Stalled {
                started,
                release: std::sync::Mutex::new(release),
                calls: std::sync::atomic::AtomicUsize::new(0),
            },
            started_rx,
            release_tx,
        )
    }

    /// Releases a stalled listing when dropped (also on a failed assertion),
    /// so no walk thread outlives its test.
    struct ReleaseOnDrop(std::sync::mpsc::Sender<()>);

    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            for _ in 0..8 {
                let _ = self.0.send(());
            }
        }
    }

    /// A listing whose walks are gated one by one: the walk that calls it
    /// k-th waits for gate k, so a test releases walk k and no other. A call
    /// past the gates is not held.
    struct Gated {
        started: std::sync::mpsc::Sender<()>,
        gates: std::sync::Mutex<std::collections::VecDeque<std::sync::mpsc::Receiver<()>>>,
        calls: std::sync::atomic::AtomicUsize,
    }

    impl VaultInventoryPort for Gated {
        fn list(&self, _root: &VaultRoot) -> Result<VaultListing, VaultInventoryError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let gate = self.gates.lock().expect("gates").pop_front();
            self.started.send(()).expect("test is listening");
            if let Some(gate) = gate {
                gate.recv().expect("test releases the walk");
            }
            Ok(VaultListing::default())
        }
    }

    /// `count` gated walks, the channel their starts arrive on, and the
    /// handle that releases them one by one (and all of them when dropped, so
    /// no walk thread outlives its test).
    fn gated(count: usize) -> (Gated, std::sync::mpsc::Receiver<()>, Gates) {
        let (started, started_rx) = std::sync::mpsc::channel();
        let (senders, receivers): (Vec<_>, std::collections::VecDeque<_>) =
            (0..count).map(|_| std::sync::mpsc::channel()).unzip();
        (
            Gated {
                started,
                gates: std::sync::Mutex::new(receivers),
                calls: std::sync::atomic::AtomicUsize::new(0),
            },
            started_rx,
            Gates(senders),
        )
    }

    struct Gates(Vec<std::sync::mpsc::Sender<()>>);

    impl Gates {
        fn release(&self, walk: usize) {
            self.0[walk].send(()).expect("the walk waits");
        }
    }

    impl Drop for Gates {
        fn drop(&mut self) {
            for gate in &self.0 {
                let _ = gate.send(());
            }
        }
    }

    /// R4 and R3 (T2 and T2b reviews): a walk that stalls leaves the vault
    /// `unavailable` (`check-timed-out`) at its deadline, not `checking` for
    /// good; a check after the deadline starts another walk; running walks
    /// are capped, abandoned ones included, and at the cap nothing starts and
    /// the state stays timed out; every walk ends with the vault's answer.
    #[test]
    fn a_stalled_walk_times_out_new_walks_are_capped_and_the_newest_answer_counts() {
        let s = setup();
        let vault = VaultState::open_with_deadline(&s.app_data, std::time::Duration::ZERO);
        register(&vault, &s.vault_dir, Some(&s.workspace), &s.work_area).expect("register");
        let (inventory, started, release) = stalled();
        std::thread::scope(|scope| {
            let releaser = ReleaseOnDrop(release);
            let mut walks = Vec::new();
            for walk in 1..=MAX_VAULT_WALKS {
                walks.push(
                    scope.spawn(|| run_check(&vault, Some(&s.workspace), &s.work_area, &inventory)),
                );
                started.recv().expect("the walk started");
                assert_eq!(inventory.calls.load(Ordering::SeqCst), walk);
                let dto = vault_dto(&vault, Some(&s.workspace), &s.work_area);
                assert_eq!(dto.state, VaultStateTag::Unavailable);
                assert_eq!(dto.unavailable, Some(VaultUnavailableTag::CheckTimedOut));
            }
            let again = run_check(&vault, Some(&s.workspace), &s.work_area, &inventory);
            assert_eq!(
                again,
                VaultStatus::Unavailable(Unavailable::CheckTimedOut),
                "at the cap a check answers the state it is in"
            );
            assert_eq!(
                inventory.calls.load(Ordering::SeqCst),
                MAX_VAULT_WALKS,
                "no walk past the cap"
            );
            drop(releaser);
            let answers: Vec<_> = walks.into_iter().map(|w| w.join().expect("walk")).collect();
            assert_eq!(
                answers.last(),
                Some(&VaultStatus::Clear),
                "the newest answers"
            );
        });
        assert_eq!(inventory.calls.load(Ordering::SeqCst), MAX_VAULT_WALKS);
        assert_eq!(vault.recorded(), VaultStatus::Clear);
    }

    /// R3 (T2b review): picking a different vault after a walk stalled past
    /// its deadline gets the new vault walked, instead of reading
    /// `check-timed-out` for good; the stalled walk's late answer is dropped
    /// and starts no walk of its own.
    #[test]
    fn a_pick_after_a_stalled_walk_is_checked() {
        let s = setup();
        let vault = VaultState::open_with_deadline(&s.app_data, std::time::Duration::ZERO);
        register(&vault, &s.vault_dir, Some(&s.workspace), &s.work_area).expect("register");
        let (inventory, started, release) = stalled();
        std::thread::scope(|scope| {
            let releaser = ReleaseOnDrop(release);
            let stalled_walk =
                scope.spawn(|| run_check(&vault, Some(&s.workspace), &s.work_area, &inventory));
            started.recv().expect("the first walk started");
            let other = s.scratch.dir("other-vault");
            register(&vault, &other, Some(&s.workspace), &s.work_area).expect("register");
            let picked =
                scope.spawn(|| run_check(&vault, Some(&s.workspace), &s.work_area, &inventory));
            started.recv().expect("the picked vault was walked");
            assert_eq!(inventory.calls.load(Ordering::SeqCst), 2);
            drop(releaser);
            assert_eq!(picked.join().expect("picked walk"), VaultStatus::Clear);
            stalled_walk.join().expect("stalled walk");
        });
        assert_eq!(inventory.calls.load(Ordering::SeqCst), 2, "no third walk");
        assert_eq!(vault.recorded(), VaultStatus::Clear);
    }

    /// R3 and R4 (T2c review): pressing Check again after the deadline starts
    /// a second walk, and the first, slow one that then finishes is applied:
    /// the banner can clear. The second walk's later answer is newer and
    /// replaces it; no third walk starts.
    #[test]
    fn a_slow_walk_that_finishes_after_a_second_walk_started_is_applied() {
        let s = setup();
        let vault = VaultState::open_with_deadline(&s.app_data, std::time::Duration::ZERO);
        register(&vault, &s.vault_dir, Some(&s.workspace), &s.work_area).expect("register");
        let (inventory, started, gates) = gated(2);
        std::thread::scope(|scope| {
            let slow =
                scope.spawn(|| run_check(&vault, Some(&s.workspace), &s.work_area, &inventory));
            started.recv().expect("the slow walk started");
            let again =
                scope.spawn(|| run_check(&vault, Some(&s.workspace), &s.work_area, &inventory));
            started.recv().expect("Check again started a second walk");
            assert_eq!(inventory.calls.load(Ordering::SeqCst), 2);
            gates.release(0);
            assert_eq!(slow.join().expect("slow walk"), VaultStatus::Clear);
            let dto = vault_dto(&vault, Some(&s.workspace), &s.work_area);
            assert_eq!(dto.state, VaultStateTag::Clear, "the banner clears");
            gates.release(1);
            assert_eq!(again.join().expect("second walk"), VaultStatus::Clear);
        });
        assert_eq!(inventory.calls.load(Ordering::SeqCst), 2, "no third walk");
        assert_eq!(vault.recorded(), VaultStatus::Clear);
    }

    /// R3 (T2c review): a vault picked while every place is taken is walked
    /// when an older, abandoned walk ends, even though the newest walk stays
    /// hung.
    #[test]
    fn a_pick_at_the_cap_is_walked_when_an_older_walk_ends() {
        let s = setup();
        let vault = VaultState::open_with_deadline(&s.app_data, std::time::Duration::ZERO);
        register(&vault, &s.vault_dir, Some(&s.workspace), &s.work_area).expect("register");
        let (inventory, started, gates) = gated(MAX_VAULT_WALKS);
        std::thread::scope(|scope| {
            let mut walks = Vec::new();
            for _ in 0..MAX_VAULT_WALKS {
                walks.push(
                    scope.spawn(|| run_check(&vault, Some(&s.workspace), &s.work_area, &inventory)),
                );
                started.recv().expect("the walk started");
            }
            let other = s.scratch.dir("other-vault");
            register(&vault, &other, Some(&s.workspace), &s.work_area).expect("register");
            assert_eq!(
                run_check(&vault, Some(&s.workspace), &s.work_area, &inventory),
                VaultStatus::Unavailable(Unavailable::CheckTimedOut),
                "at the cap the picked vault waits"
            );
            assert_eq!(inventory.calls.load(Ordering::SeqCst), MAX_VAULT_WALKS);
            // The oldest walk ends while the newest stays hung: the picked
            // vault is walked in its place (a fourth call, which is not gated).
            gates.release(0);
            started.recv().expect("the picked vault's walk started");
            assert_eq!(inventory.calls.load(Ordering::SeqCst), MAX_VAULT_WALKS + 1);
            assert!(
                !walks[MAX_VAULT_WALKS - 1].is_finished(),
                "the newest still hangs"
            );
            drop(gates);
            for walk in walks {
                walk.join().expect("walk");
            }
        });
        assert_eq!(vault.recorded(), VaultStatus::Clear);
    }

    /// A vault picked while a walk runs is checked as soon as that walk
    /// ends: its stale answer is dropped, then one more walk, for the new
    /// vault, runs on the same thread, so there is still one walk at a time.
    #[test]
    fn a_pick_during_a_walk_is_checked_once_that_walk_ends() {
        let s = setup();
        let vault = VaultState::open(&s.app_data);
        register(&vault, &s.vault_dir, Some(&s.workspace), &s.work_area).expect("register");
        let (inventory, started, release) = stalled();
        std::thread::scope(|scope| {
            let walk =
                scope.spawn(|| run_check(&vault, Some(&s.workspace), &s.work_area, &inventory));
            started.recv().expect("the walk started");
            let other = s.scratch.dir("other-vault");
            register(&vault, &other, Some(&s.workspace), &s.work_area).expect("register");
            assert_eq!(
                run_check(&vault, Some(&s.workspace), &s.work_area, &inventory),
                VaultStatus::Checking,
                "the running walk is not joined by a second one"
            );
            release.send(()).expect("release the first walk");
            started.recv().expect("the second walk started");
            release.send(()).expect("release the second walk");
            assert_eq!(walk.join().expect("walk"), VaultStatus::Clear);
        });
        assert_eq!(inventory.calls.load(Ordering::SeqCst), 2);
        assert_eq!(vault.recorded(), VaultStatus::Clear);
    }

    // ---- Start, then return (S3, T2d) -------------------------------------------------

    /// A listing that panics, as a walk whose inventory fails hard.
    struct Panicking;

    impl VaultInventoryPort for Panicking {
        fn list(&self, _root: &VaultRoot) -> Result<VaultListing, VaultInventoryError> {
            panic!("the inventory failed");
        }
    }

    /// Codex P2 (T2d): `vault_check` and `vault_pick` start the walk and
    /// return at once. The command returns while the walk is still blocked
    /// in its listing, with the vault `checking`; the walk's answer is read
    /// later.
    #[test]
    fn starting_a_check_returns_while_the_walk_is_still_blocked() {
        let s = setup();
        let vault = VaultState::open(&s.app_data);
        register(&vault, &s.vault_dir, Some(&s.workspace), &s.work_area).expect("register");
        let (inventory, started, gates) = gated(1);
        std::thread::scope(|scope| {
            let gates = gates;
            let mut walk = None;
            start_check(|signal| {
                walk = Some(scope.spawn(|| {
                    run_check_signalled(
                        &vault,
                        Some(&s.workspace),
                        &s.work_area,
                        &inventory,
                        Some(signal),
                    )
                }));
            });
            let walk = walk.expect("the walk was spawned");
            started.recv().expect("the walk reached its listing");
            assert!(!walk.is_finished(), "the walk is still blocked");
            assert_eq!(
                vault_dto(&vault, Some(&s.workspace), &s.work_area).state,
                VaultStateTag::Checking,
                "the command answers the state while the walk runs"
            );
            gates.release(0);
            assert_eq!(walk.join().expect("walk"), VaultStatus::Clear);
        });
        assert_eq!(vault.recorded(), VaultStatus::Clear);
    }

    /// When the rules start no walk (one is still inside its deadline), the
    /// start returns at once, no second walk runs, and the state is the one
    /// the running walk left.
    #[test]
    fn starting_a_check_beside_a_running_walk_starts_nothing() {
        let s = setup();
        let vault = VaultState::open(&s.app_data);
        register(&vault, &s.vault_dir, Some(&s.workspace), &s.work_area).expect("register");
        let (inventory, started, gates) = gated(1);
        std::thread::scope(|scope| {
            let gates = gates;
            let first =
                scope.spawn(|| run_check(&vault, Some(&s.workspace), &s.work_area, &inventory));
            started.recv().expect("the first walk started");
            let mut second = None;
            start_check(|signal| {
                second = Some(scope.spawn(|| {
                    run_check_signalled(
                        &vault,
                        Some(&s.workspace),
                        &s.work_area,
                        &inventory,
                        Some(signal),
                    )
                }));
            });
            assert_eq!(
                second.expect("spawned").join().expect("second"),
                VaultStatus::Checking
            );
            assert_eq!(inventory.calls.load(Ordering::SeqCst), 1, "no second walk");
            gates.release(0);
            assert_eq!(first.join().expect("first"), VaultStatus::Clear);
        });
    }

    /// A walk that panics still ends with a recorded answer, and the start
    /// that launched it has already returned.
    #[test]
    fn a_walk_that_panics_is_recorded_as_check_failed() {
        let s = setup();
        let vault = VaultState::open(&s.app_data);
        register(&vault, &s.vault_dir, Some(&s.workspace), &s.work_area).expect("register");
        std::thread::scope(|scope| {
            let mut walk = None;
            start_check(|signal| {
                walk = Some(scope.spawn(|| {
                    run_check_signalled(
                        &vault,
                        Some(&s.workspace),
                        &s.work_area,
                        &Panicking,
                        Some(signal),
                    )
                }));
            });
            assert!(walk.expect("spawned").join().is_err(), "the walk panicked");
        });
        assert_eq!(
            vault.recorded(),
            VaultStatus::Unavailable(Unavailable::CheckFailed)
        );
    }

    /// A start whose walk thread dies before it begins still returns: the
    /// wait ends when the signal is dropped.
    #[test]
    fn a_start_returns_when_its_walk_never_begins() {
        start_check(drop);
    }

    // ---- The gate's refusal -------------------------------------------------------------

    /// Every refusing state answers `vault-blocked` with a fixed sentence
    /// that names no path; each says what to do.
    #[test]
    fn every_gate_refusal_is_vault_blocked_with_a_path_free_message() {
        let refusals = [
            GateRefusal::Checking,
            GateRefusal::Blocked,
            GateRefusal::Unavailable(Unavailable::NotUsable),
            GateRefusal::Unavailable(Unavailable::IgnoreRulesUnavailable),
        ];
        let mut messages = std::collections::BTreeSet::new();
        for refusal in refusals {
            let error = gate_error(refusal);
            assert_eq!(error.code, ShellErrorCode::VaultBlocked);
            assert!(!error.message.contains('/'), "{}", error.message);
            assert!(error.detail.is_none());
            messages.insert(error.message);
        }
        assert!(
            messages.len() >= 3,
            "checking, blocked and unavailable differ"
        );
    }
}
