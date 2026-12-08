//! The vault, application side (S2, S4, S5): where the vault may live and
//! the diagnose use case over a port.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use omnifrons_app::WorkspaceRoot;
use omnifrons_app::vault::{
    VaultInventoryError, VaultInventoryPort, VaultListing, VaultRoot, VaultRootError, diagnose,
};
use omnifrons_app::work_area::WorkAreaRoot;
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

fn work_area(fixture: &Fixture, relative: &str, workspaces: &[&WorkspaceRoot]) -> WorkAreaRoot {
    WorkAreaRoot::open(&fixture.0.join(relative), workspaces).expect("work area")
}

#[test]
fn a_vault_beside_the_workspaces_and_the_work_area_is_accepted() {
    let fixture = Fixture::new("accepted");
    let ws = workspace(&fixture.dir("ws"));
    let area = work_area(&fixture, "area", &[&ws]);
    let vault = fixture.dir("vault");

    let root = VaultRoot::new(&vault, &[&ws], &area).expect("accepted");

    assert_eq!(root.path(), vault.as_path());
}

#[test]
fn a_vault_path_is_canonicalized_before_it_is_kept() {
    let fixture = Fixture::new("canonical");
    let ws = workspace(&fixture.dir("ws"));
    let area = work_area(&fixture, "area", &[&ws]);
    let vault = fixture.dir("vault");
    let indirect = fixture.0.join("vault").join("..").join("vault");

    let root = VaultRoot::new(&indirect, &[&ws], &area).expect("accepted");

    assert_eq!(root.path(), vault.as_path());
}

#[test]
fn a_vault_inside_a_workspace_is_refused() {
    let fixture = Fixture::new("inside-ws");
    let ws = workspace(&fixture.dir("ws"));
    let area = work_area(&fixture, "area", &[&ws]);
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
    let area = work_area(&fixture, "area", &[&ws]);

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
    let area = work_area(&fixture, "area", &[&ws]);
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
    let area = work_area(&fixture, "area", &[&ws]);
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
    let area = work_area(&fixture, "area", &[&ws]);

    assert_eq!(
        VaultRoot::new(&fixture.0.join("area"), &[&ws], &area),
        Err(VaultRootError::InsideWorkArea)
    );
}

#[test]
fn a_vault_containing_a_workspace_is_refused() {
    let fixture = Fixture::new("contains-ws");
    let ws = workspace(&fixture.dir("vault/project"));
    let area = work_area(&fixture, "area", &[&ws]);

    assert_eq!(
        VaultRoot::new(&fixture.0.join("vault"), &[&ws], &area),
        Err(VaultRootError::ContainsWorkspace)
    );
}

#[test]
fn a_vault_containing_the_work_area_is_refused() {
    let fixture = Fixture::new("contains-area");
    let ws = workspace(&fixture.dir("ws"));
    let area = work_area(&fixture, "vault/area", &[&ws]);

    assert_eq!(
        VaultRoot::new(&fixture.0.join("vault"), &[&ws], &area),
        Err(VaultRootError::ContainsWorkArea)
    );
}

#[test]
fn a_missing_directory_and_a_file_are_unusable() {
    let fixture = Fixture::new("unusable");
    let ws = workspace(&fixture.dir("ws"));
    let area = work_area(&fixture, "area", &[&ws]);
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
    let area = work_area(&fixture, "area", &[&ws]);
    let sibling = fixture.dir("ws-notes");

    assert!(VaultRoot::new(&sibling, &[&ws], &area).is_ok());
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
    let area = work_area(fixture, "area", &[&ws]);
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
