//! S2-S4: one porcelain-v2 status classifies tracked changes against
//! `HEAD`, untracked, ignored, nested repositories, submodules, and
//! conflicts, without rewriting the user's index.

use omnifrons_adapters::git_cli::{ChangeKind, FileMode, GitPath, TrackedChange, WorktreeStatus};

use crate::support::{Sandbox, backdate, index_bytes, write};

fn tracked<'a>(status: &'a WorktreeStatus, path: &str) -> &'a TrackedChange {
    status
        .tracked
        .iter()
        .find(|change| change.path == GitPath::from(path))
        .unwrap_or_else(|| panic!("{path} not tracked in {status:#?}"))
}

fn paths(list: &[GitPath]) -> Vec<String> {
    list.iter().map(ToString::to_string).collect()
}

#[test]
fn status_classifies_every_class_and_leaves_the_index_alone() {
    let sandbox = Sandbox::new("status");
    let repo = sandbox.init_repo(
        "repo",
        &[
            ("keep.txt", b"keep\n"),
            ("modify.txt", b"before\n"),
            ("delete.txt", b"gone soon\n"),
            ("unstage.txt", b"tracked, then untracked\n"),
            (".gitignore", b"*.log\nbuild/\n"),
        ],
    );
    write(&repo, "modify.txt", b"after\n");
    std::fs::remove_file(repo.join("delete.txt")).unwrap();
    sandbox.git(&repo, &["rm", "-q", "--cached", "unstage.txt"]);
    write(&repo, "added.txt", b"new and staged\n");
    sandbox.git(&repo, &["add", "added.txt"]);
    write(&repo, "ghost.txt", b"staged, then deleted\n");
    sandbox.git(&repo, &["add", "ghost.txt"]);
    std::fs::remove_file(repo.join("ghost.txt")).unwrap();
    write(&repo, "two.txt", b"untracked\n");
    write(&repo, "untracked/one.txt", b"untracked too\n");
    write(&repo, "debug.log", b"ignored\n");
    write(&repo, "build/out.bin", b"ignored dir\n");
    let nested = repo.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    sandbox.git(&nested, &["init", "-q"]);
    write(&nested, "inner.txt", b"inner\n");
    // Same bytes, new stat data: a status that refreshed the index would
    // rewrite it here.
    backdate(&repo.join("keep.txt"));
    let index_before = index_bytes(&repo);

    let status = sandbox.cli.status(&repo).expect("status");

    assert_eq!(index_bytes(&repo), index_before, "status rewrote the index");
    let modified = tracked(&status, "modify.txt");
    assert_eq!(
        (modified.kind, modified.staged, modified.unstaged),
        (ChangeKind::Modified, '.', 'M')
    );
    assert_eq!(
        (modified.head_mode, modified.worktree_mode),
        (FileMode::REGULAR, FileMode::REGULAR)
    );
    let deleted = tracked(&status, "delete.txt");
    assert_eq!(
        (deleted.kind, deleted.worktree_mode),
        (ChangeKind::Deleted, FileMode::ABSENT)
    );
    // Removed from the index (`git rm --cached`) but still in the
    // worktree: one tracked change, the worktree's file against `HEAD`.
    let unstaged = tracked(&status, "unstage.txt");
    assert_eq!(
        (unstaged.kind, unstaged.staged, unstaged.worktree_mode),
        (ChangeKind::Modified, 'D', FileMode::REGULAR)
    );
    let added = tracked(&status, "added.txt");
    assert_eq!(
        (added.kind, added.head_mode),
        (ChangeKind::Added, FileMode::ABSENT)
    );
    assert!(added.head_oid.is_zero());
    assert_eq!(tracked(&status, "ghost.txt").kind, ChangeKind::Unchanged);
    assert!(
        status
            .tracked
            .iter()
            .all(|change| change.path != GitPath::from("keep.txt"))
    );
    assert_eq!(paths(&status.untracked), ["two.txt", "untracked/one.txt"]);
    assert_eq!(paths(&status.nested_repositories), ["nested"]);
    assert_eq!(paths(&status.ignored), ["build/", "debug.log"]);
    assert!(status.conflicted.is_empty());
    assert!(status.submodules.is_empty());
}

#[cfg(unix)]
#[test]
fn a_file_replaced_by_a_symlink_is_a_type_change() {
    let sandbox = Sandbox::new("status-type");
    let repo = sandbox.init_repo("repo", &[("link.txt", b"a file\n"), ("target.txt", b"t\n")]);
    std::fs::remove_file(repo.join("link.txt")).unwrap();
    std::os::unix::fs::symlink("target.txt", repo.join("link.txt")).unwrap();
    let status = sandbox.cli.status(&repo).expect("status");
    let change = tracked(&status, "link.txt");
    assert_eq!(change.kind, ChangeKind::TypeChanged);
    assert_eq!(
        (change.head_mode, change.worktree_mode),
        (FileMode::REGULAR, FileMode::SYMLINK)
    );
}

/// A file removed from the index and replaced by a symbolic link in the
/// worktree is a type change of the worktree's content, not a deletion
/// plus an untracked path.
#[cfg(unix)]
#[test]
fn a_path_removed_from_the_index_and_relinked_is_a_type_change() {
    let sandbox = Sandbox::new("status-rm-cached");
    let repo = sandbox.init_repo("repo", &[("f.txt", b"a file\n"), ("target.txt", b"t\n")]);
    sandbox.git(&repo, &["rm", "-q", "--cached", "f.txt"]);
    std::fs::remove_file(repo.join("f.txt")).unwrap();
    std::os::unix::fs::symlink("target.txt", repo.join("f.txt")).unwrap();
    let status = sandbox.cli.status(&repo).expect("status");
    let change = tracked(&status, "f.txt");
    assert_eq!(
        (change.kind, change.head_mode, change.worktree_mode),
        (
            ChangeKind::TypeChanged,
            FileMode::REGULAR,
            FileMode::SYMLINK
        )
    );
    assert!(status.untracked.is_empty(), "{status:#?}");
}

#[test]
fn status_reports_conflicted_entries() {
    let sandbox = Sandbox::new("status-conflict");
    let repo = sandbox.init_repo("repo", &[("a.txt", b"base\n")]);
    sandbox.git(&repo, &["checkout", "-q", "-b", "other"]);
    write(&repo, "a.txt", b"other\n");
    sandbox.commit_all(&repo, "other");
    sandbox.git(&repo, &["checkout", "-q", "main"]);
    write(&repo, "a.txt", b"main\n");
    sandbox.commit_all(&repo, "main");
    assert!(
        !sandbox
            .try_git(&repo, &["merge", "-q", "other"])
            .status
            .success()
    );
    let status = sandbox.cli.status(&repo).expect("status");
    assert_eq!(status.conflicted.len(), 1, "{status:#?}");
    assert_eq!(status.conflicted[0].path, GitPath::from("a.txt"));
    assert_eq!(status.conflicted[0].code, "UU");
}

#[test]
fn status_reports_a_dirty_submodule_with_its_flags() {
    let sandbox = Sandbox::new("status-sub");
    let source = sandbox.init_repo("subsource", &[("lib.txt", b"lib\n")]);
    let repo = sandbox.init_repo("repo", &[("a.txt", b"a\n")]);
    sandbox.git(
        &repo,
        &["submodule", "add", "-q", source.to_str().unwrap(), "sub"],
    );
    sandbox.commit_all(&repo, "add submodule");
    assert!(
        sandbox
            .cli
            .status(&repo)
            .expect("clean status")
            .submodules
            .is_empty()
    );

    write(&repo, "sub/lib.txt", b"changed\n");
    write(&repo, "sub/extra.txt", b"untracked\n");
    let status = sandbox.cli.status(&repo).expect("dirty status");
    assert_eq!(status.submodules.len(), 1, "{status:#?}");
    let sub = &status.submodules[0];
    assert_eq!(sub.path, GitPath::from("sub"));
    assert!(
        !sub.commit_changed && sub.tracked_changes && sub.untracked_changes,
        "{sub:?}"
    );
    assert!(
        status.tracked.is_empty(),
        "a submodule is not a tracked file: {status:#?}"
    );

    let sub_repo = repo.join("sub");
    sandbox.commit_all(&sub_repo, "inside the submodule");
    let status = sandbox.cli.status(&repo).expect("moved status");
    let sub = &status.submodules[0];
    assert!(
        sub.commit_changed && !sub.tracked_changes && !sub.untracked_changes,
        "{sub:?}"
    );
}

/// Whether a deliberate read of a file beside `repo` moves a backdated
/// access time on its filesystem. On a `noatime` (or `lazytime`-only) mount
/// a read never does, and a test that watches the access time would pass
/// without proving anything (issue #267). The probe file is removed again.
fn a_read_moves_the_access_time(repo: &std::path::Path) -> bool {
    use std::fs::FileTimes;
    use std::io::Read as _;
    use std::time::{Duration, SystemTime};

    let probe = repo
        .parent()
        .expect("the repository has a parent directory")
        .join("atime-probe");
    std::fs::write(&probe, b"probe\n").expect("probe file");
    let year_ago = SystemTime::now() - Duration::from_hours(365 * 24);
    let hour_ago = SystemTime::now() - Duration::from_hours(1);
    std::fs::File::options()
        .write(true)
        .open(&probe)
        .and_then(|file| {
            file.set_times(
                FileTimes::new()
                    .set_accessed(year_ago)
                    .set_modified(hour_ago),
            )
        })
        .expect("set probe times");
    let mut content = String::new();
    std::fs::File::open(&probe)
        .and_then(|mut file| file.read_to_string(&mut content))
        .expect("read probe");
    let after = std::fs::metadata(&probe)
        .and_then(|meta| meta.accessed())
        .expect("probe atime");
    let _ = std::fs::remove_file(&probe);
    after != year_ago
}

#[test]
fn ignored_untracked_lists_ignored_paths_never_tracked_ones_and_reads_no_content() {
    use std::fs::FileTimes;
    use std::time::{Duration, SystemTime};

    let sandbox = Sandbox::new("ignored-untracked");
    let repo = sandbox.init_repo(
        "repo",
        &[
            ("keep.txt", b"keep\n"),
            ("pinned.log", b"tracked but matches\n"),
            (".gitignore", b"*.log\nbuild/\n"),
        ],
    );
    // `init_repo` honours `.gitignore`, so a tracked path that matches a
    // pattern has to be forced in.
    sandbox.git(&repo, &["add", "-f", "pinned.log"]);
    sandbox.commit_all(&repo, "track pinned.log");
    write(&repo, "debug.log", b"ignored\n");
    write(&repo, "sub/trace.log", b"ignored\n");
    write(&repo, "sub/other.txt", b"untracked, not ignored\n");
    write(&repo, "build/out.bin", b"ignored dir\n");
    write(&repo, "plain.txt", b"untracked, not ignored\n");
    // Same bytes, new stat data, an access time far in the past: a read of
    // the tracked file would move it, but only where a read moves an access
    // time at all (issue #267).
    let atime_is_observable = a_read_moves_the_access_time(&repo);
    if !atime_is_observable {
        eprintln!(
            "ignored_untracked: a read does not move the access time on this filesystem \
             (noatime or lazytime), so the no-read assertion is skipped; the listing and the \
             index are still checked"
        );
    }
    let year_ago = SystemTime::now() - Duration::from_hours(365 * 24);
    let hour_ago = SystemTime::now() - Duration::from_hours(1);
    std::fs::File::options()
        .write(true)
        .open(repo.join("keep.txt"))
        .and_then(|file| {
            file.set_times(
                FileTimes::new()
                    .set_accessed(year_ago)
                    .set_modified(hour_ago),
            )
        })
        .expect("set times");
    let index_before = index_bytes(&repo);

    let mut ignored = paths(&sandbox.cli.ignored_untracked(&repo).expect("ignored"));
    ignored.sort();

    assert_eq!(ignored, ["build/", "debug.log", "sub/trace.log"]);
    assert_eq!(index_bytes(&repo), index_before, "the index changed");
    if atime_is_observable {
        let atime = std::fs::metadata(repo.join("keep.txt"))
            .expect("stat")
            .accessed()
            .expect("atime");
        assert_eq!(atime, year_ago, "a tracked file was read");
    }
}
