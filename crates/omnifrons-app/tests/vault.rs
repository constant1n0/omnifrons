//! The vault, application side (S2, S4, S5): where the vault may live and
//! the diagnose use case over a port.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use omnifrons_app::WorkspaceRoot;
use omnifrons_app::vault::{
    VaultInventoryError, VaultInventoryPort, VaultListing, VaultRoot, VaultRootError, diagnose,
};
use omnifrons_domain::handoff::manifest::RepoPath;
use omnifrons_domain::vault::{
    BlockReason, BlockingEntry, Incomplete, MarkdownEntry, MarkdownState, VaultDiagnostic,
};

/// A drop-guard temp directory holding the locations one test needs.
struct Fixture(PathBuf);

impl Fixture {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "omnifrons-vault-test-{}-{label}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("fixture dir");
        Self(std::fs::canonicalize(&dir).expect("canonical fixture"))
    }

    fn dir(&self, relative: &str) -> PathBuf {
        let path = self.0.join(relative);
        std::fs::create_dir_all(&path).expect("fixture subdir");
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn workspace(path: &Path) -> WorkspaceRoot {
    WorkspaceRoot::new(path).expect("valid workspace")
}

/// The configured work-area path under the fixture. Nothing is created: the
/// vault check compares paths only (HAP-001-R7).
fn work_area(fixture: &Fixture, relative: &str) -> PathBuf {
    fixture.0.join(relative)
}

#[test]
fn a_vault_beside_the_workspaces_and_the_work_area_is_accepted() {
    let fixture = Fixture::new("accepted");
    let ws = workspace(&fixture.dir("ws"));
    let area = work_area(&fixture, "area");
    let vault = fixture.dir("vault");

    let root = VaultRoot::new(&vault, &[&ws], &area).expect("accepted");

    assert_eq!(root.path(), vault.as_path());
}

#[test]
fn a_vault_path_is_canonicalized_before_it_is_kept() {
    let fixture = Fixture::new("canonical");
    let ws = workspace(&fixture.dir("ws"));
    let area = work_area(&fixture, "area");
    let vault = fixture.dir("vault");
    let indirect = fixture.0.join("vault").join("..").join("vault");

    let root = VaultRoot::new(&indirect, &[&ws], &area).expect("accepted");

    assert_eq!(root.path(), vault.as_path());
}

#[test]
fn a_vault_inside_a_workspace_is_refused() {
    let fixture = Fixture::new("inside-ws");
    let ws = workspace(&fixture.dir("ws"));
    let area = work_area(&fixture, "area");
    let inside = fixture.dir("ws/notes");

    assert_eq!(
        VaultRoot::new(&inside, &[&ws], &area),
        Err(VaultRootError::InsideWorkspace)
    );
}

#[test]
fn a_vault_equal_to_a_workspace_is_refused() {
    let fixture = Fixture::new("equal-ws");
    let ws = workspace(&fixture.dir("ws"));
    let area = work_area(&fixture, "area");

    assert_eq!(
        VaultRoot::new(&fixture.0.join("ws"), &[&ws], &area),
        Err(VaultRootError::InsideWorkspace)
    );
}

#[test]
#[cfg(unix)]
fn a_vault_reached_through_a_link_into_a_workspace_is_refused() {
    let fixture = Fixture::new("link-ws");
    let ws = workspace(&fixture.dir("ws"));
    let area = work_area(&fixture, "area");
    let link = fixture.0.join("elsewhere");
    std::os::unix::fs::symlink(fixture.0.join("ws"), &link).expect("symlink");

    assert_eq!(
        VaultRoot::new(&link, &[&ws], &area),
        Err(VaultRootError::InsideWorkspace)
    );
}

#[test]
fn a_vault_inside_the_work_area_is_refused() {
    let fixture = Fixture::new("inside-area");
    let ws = workspace(&fixture.dir("ws"));
    let area = work_area(&fixture, "area");
    let inside = fixture.dir("area/vault");

    assert_eq!(
        VaultRoot::new(&inside, &[&ws], &area),
        Err(VaultRootError::InsideWorkArea)
    );
}

#[test]
fn a_vault_equal_to_the_work_area_is_refused() {
    let fixture = Fixture::new("equal-area");
    let ws = workspace(&fixture.dir("ws"));
    let area = fixture.dir("area");

    assert_eq!(
        VaultRoot::new(&fixture.0.join("area"), &[&ws], &area),
        Err(VaultRootError::InsideWorkArea)
    );
}

#[test]
fn a_vault_containing_a_workspace_is_refused() {
    let fixture = Fixture::new("contains-ws");
    let ws = workspace(&fixture.dir("vault/project"));
    let area = work_area(&fixture, "area");

    assert_eq!(
        VaultRoot::new(&fixture.0.join("vault"), &[&ws], &area),
        Err(VaultRootError::ContainsWorkspace)
    );
}

#[test]
fn a_vault_containing_the_work_area_is_refused() {
    let fixture = Fixture::new("contains-area");
    let ws = workspace(&fixture.dir("ws"));
    let area = fixture.dir("vault/area");

    assert_eq!(
        VaultRoot::new(&fixture.0.join("vault"), &[&ws], &area),
        Err(VaultRootError::ContainsWorkArea)
    );
}

#[test]
fn checking_a_vault_creates_no_work_area() {
    let fixture = Fixture::new("no-create");
    let ws = workspace(&fixture.dir("ws"));
    let area = work_area(&fixture, "state/area");
    let vault = fixture.dir("vault");

    let root = VaultRoot::new(&vault, &[&ws], &area).expect("accepted");

    assert_eq!(root.path(), vault.as_path());
    assert!(!area.exists(), "the work area must not be created");
    assert!(
        !fixture.0.join("state").exists(),
        "no ancestor of the work area may be created"
    );
}

#[test]
fn the_refusals_that_can_apply_hold_against_a_work_area_that_does_not_exist() {
    let fixture = Fixture::new("absent-area");
    let ws = workspace(&fixture.dir("ws"));
    let area = work_area(&fixture, "area");

    // A vault cannot lie inside a directory that is not there, so the
    // refusals left are the workspace ones and the vault containing the
    // absent area.
    let containing = fixture.dir("vault");
    let nested_area = containing.join("area");
    assert_eq!(
        VaultRoot::new(&containing, &[&ws], &nested_area),
        Err(VaultRootError::ContainsWorkArea)
    );
    assert_eq!(
        VaultRoot::new(&fixture.0.join("ws"), &[&ws], &area),
        Err(VaultRootError::InsideWorkspace)
    );
    let outer = fixture.dir("outer");
    let inner = workspace(&fixture.dir("outer/project"));
    assert_eq!(
        VaultRoot::new(&outer, &[&inner], &area),
        Err(VaultRootError::ContainsWorkspace)
    );
    assert!(!area.exists());
    assert!(!nested_area.exists());
}

#[test]
fn a_missing_directory_and_a_file_are_unusable() {
    let fixture = Fixture::new("unusable");
    let ws = workspace(&fixture.dir("ws"));
    let area = work_area(&fixture, "area");
    std::fs::write(fixture.0.join("file.md"), b"x").expect("file");

    assert_eq!(
        VaultRoot::new(&fixture.0.join("absent"), &[&ws], &area),
        Err(VaultRootError::Unusable)
    );
    assert_eq!(
        VaultRoot::new(&fixture.0.join("file.md"), &[&ws], &area),
        Err(VaultRootError::Unusable)
    );
}

#[test]
fn a_sibling_whose_name_starts_like_a_workspace_is_not_inside_it() {
    let fixture = Fixture::new("prefix");
    let ws = workspace(&fixture.dir("ws"));
    let area = work_area(&fixture, "area");
    let sibling = fixture.dir("ws-notes");

    assert!(VaultRoot::new(&sibling, &[&ws], &area).is_ok());
}

/// An absent work area is compared where it would canonicalize: behind a
/// link that resolves into the vault, it lies inside the vault even though
/// its configured path names a different directory. Nothing is created
/// while the check runs.
#[test]
#[cfg(unix)]
fn an_absent_work_area_behind_a_link_into_the_vault_is_refused() {
    let fixture = Fixture::new("area-link");
    let ws = workspace(&fixture.dir("ws"));
    let vault = fixture.dir("vault");
    let link = fixture.0.join("state");
    std::os::unix::fs::symlink(&vault, &link).expect("symlink");
    let area = link.join("omnifrons").join("area");

    assert_eq!(
        VaultRoot::new(&vault, &[&ws], &area),
        Err(VaultRootError::ContainsWorkArea)
    );
    assert!(
        !vault.join("omnifrons").exists(),
        "the check must create nothing behind the link"
    );
}

/// A work area whose projection has no existing ancestor to anchor on (a
/// relative path that does not exist) cannot be compared, so the vault is
/// refused as unusable rather than accepted unchecked.
#[test]
fn a_work_area_with_no_existing_ancestor_makes_the_vault_unusable() {
    let fixture = Fixture::new("area-unanchored");
    let ws = workspace(&fixture.dir("ws"));
    let vault = fixture.dir("vault");
    let relative = PathBuf::from(format!(
        "omnifrons-absent-relative-area-{}",
        std::process::id()
    ));
    assert!(!relative.exists(), "the relative path must not exist");

    assert_eq!(
        VaultRoot::new(&vault, &[&ws], &relative),
        Err(VaultRootError::Unusable)
    );
    assert!(!relative.exists(), "the check must create nothing");
}

/// A work area path that ends in `..` under a missing directory has no
/// last component to project, so the vault is refused as unusable. POSIX
/// only: Windows resolves `..` lexically before the lookup.
#[test]
#[cfg(unix)]
fn a_work_area_that_cannot_be_projected_makes_the_vault_unusable() {
    let fixture = Fixture::new("area-unprojectable");
    let ws = workspace(&fixture.dir("ws"));
    let vault = fixture.dir("vault");
    let area = fixture.0.join("absent").join("..");

    assert_eq!(
        VaultRoot::new(&vault, &[&ws], &area),
        Err(VaultRootError::Unusable)
    );
    assert!(
        !fixture.0.join("absent").exists(),
        "the check must create nothing"
    );
}

/// A port that answers a fixed listing and counts its calls.
struct FakePort {
    answer: Result<VaultListing, VaultInventoryError>,
    calls: Cell<u32>,
}

impl FakePort {
    fn new(answer: Result<VaultListing, VaultInventoryError>) -> Self {
        Self {
            answer,
            calls: Cell::new(0),
        }
    }
}

impl VaultInventoryPort for FakePort {
    fn list(&self, _root: &VaultRoot) -> Result<VaultListing, VaultInventoryError> {
        self.calls.set(self.calls.get() + 1);
        self.answer.clone()
    }
}

fn entry(path: &str, state: MarkdownState) -> MarkdownEntry {
    MarkdownEntry {
        path: RepoPath::new(path).expect("valid path"),
        state,
    }
}

fn root_for(fixture: &Fixture) -> VaultRoot {
    let ws = workspace(&fixture.dir("ws"));
    let area = work_area(fixture, "area");
    VaultRoot::new(&fixture.dir("vault"), &[&ws], &area).expect("vault")
}

#[test]
fn diagnose_is_clear_when_every_note_is_local() {
    let fixture = Fixture::new("diag-clear");
    let root = root_for(&fixture);
    let port = FakePort::new(Ok(VaultListing {
        entries: vec![entry("a.md", MarkdownState::Local)],
        incomplete: None,
    }));

    assert_eq!(diagnose(&port, &root), Ok(VaultDiagnostic::Clear));
    assert_eq!(port.calls.get(), 1);
}

#[test]
fn diagnose_blocks_with_the_notes_the_port_reported() {
    let fixture = Fixture::new("diag-blocked");
    let root = root_for(&fixture);
    let port = FakePort::new(Ok(VaultListing {
        entries: vec![
            entry("z.md", MarkdownState::CloudOnly),
            entry("a.md", MarkdownState::Unreadable),
            entry("m.md", MarkdownState::Local),
        ],
        incomplete: None,
    }));

    assert_eq!(
        diagnose(&port, &root),
        Ok(VaultDiagnostic::Blocked {
            entries: vec![
                BlockingEntry {
                    path: RepoPath::new("a.md").expect("path"),
                    reason: BlockReason::Unreadable,
                },
                BlockingEntry {
                    path: RepoPath::new("z.md").expect("path"),
                    reason: BlockReason::CloudOnly,
                },
            ],
            incomplete: None,
        })
    );
}

#[test]
fn diagnose_blocks_on_an_incomplete_listing() {
    let fixture = Fixture::new("diag-incomplete");
    let root = root_for(&fixture);
    let port = FakePort::new(Ok(VaultListing {
        entries: vec![entry("a.md", MarkdownState::Local)],
        incomplete: Some(Incomplete::EntryCapReached),
    }));

    assert_eq!(
        diagnose(&port, &root),
        Ok(VaultDiagnostic::Blocked {
            entries: Vec::new(),
            incomplete: Some(Incomplete::EntryCapReached),
        })
    );
}

#[test]
fn diagnose_passes_a_port_failure_through() {
    let fixture = Fixture::new("diag-error");
    let root = root_for(&fixture);
    let port = FakePort::new(Err(VaultInventoryError::IgnoreRulesUnavailable));

    assert_eq!(
        diagnose(&port, &root),
        Err(VaultInventoryError::IgnoreRulesUnavailable)
    );
}
