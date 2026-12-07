//! S2: the candidate tree is the selected worktree files on the base (with
//! Git's end-of-line conversion, never a filter), built
//! in a temporary index; the user's index, `HEAD`, and branch never move;
//! the commit has the base as parent; its ref is create-only.

use std::path::Path;

use omnifrons_adapters::git_cli::{
    CandidateAction, CandidateRequest, CandidateSelection, CandidateTree, CommitIdentity,
    FALLBACK_IDENTITY_EMAIL, FALLBACK_IDENTITY_NAME, FileMode, GitError, GitPath, ObjectId,
    PathProblem, RefCreation, RefDeletion, RefMovement,
};

use crate::support::{Sandbox, index_bytes, write};

pub fn include(path: &str) -> CandidateSelection {
    CandidateSelection {
        path: GitPath::from(path),
        action: CandidateAction::Include,
    }
}

pub fn delete(path: &str) -> CandidateSelection {
    CandidateSelection {
        path: GitPath::from(path),
        action: CandidateAction::Delete,
    }
}

pub fn build(sandbox: &Sandbox, repo: &Path, selections: &[CandidateSelection]) -> CandidateTree {
    let base = sandbox.oid(repo, "HEAD");
    sandbox
        .cli
        .build_candidate_tree(
            repo,
            &CandidateRequest {
                base: &base,
                selections,
                max_file_bytes: 1024 * 1024,
            },
        )
        .expect("candidate tree")
}

/// `path`'s blob in `tree`, as bytes.
fn blob_at(sandbox: &Sandbox, repo: &Path, tree: &ObjectId, path: &str) -> Option<Vec<u8>> {
    let entries = sandbox.cli.tree_entries(repo, tree).expect("tree entries");
    let entry = entries
        .iter()
        .find(|entry| entry.path == GitPath::from(path))?;
    Some(
        sandbox
            .cli
            .read_blob(repo, &entry.oid, 1024 * 1024)
            .expect("blob"),
    )
}

#[test]
fn the_candidate_holds_worktree_bytes_and_leaves_index_head_and_branch_alone() {
    let sandbox = Sandbox::new("candidate");
    let repo = sandbox.init_repo(
        "repo",
        &[
            ("keep.txt", b"keep\n"),
            ("modify.txt", b"before\n"),
            ("staged.txt", b"base\n"),
            ("delete.txt", b"delete me\n"),
            ("other.txt", b"other at head\n"),
        ],
    );
    write(&repo, "modify.txt", b"after\n");
    write(&repo, "staged.txt", b"staged version\n");
    sandbox.git(&repo, &["add", "staged.txt"]);
    write(&repo, "staged.txt", b"worktree version\n");
    std::fs::remove_file(repo.join("delete.txt")).unwrap();
    write(&repo, "other.txt", b"changed but not selected\n");
    write(&repo, "new/file.txt", b"brand new\n");
    write(&repo, "skip.txt", b"untracked, not selected\n");
    write(&repo, "img.bin", b"\x89PNG\0\0binary");
    write(
        &repo,
        "pointer.dat",
        b"version https://git-lfs.github.com/spec/v1\nsize 3\n",
    );
    let index_before = index_bytes(&repo);
    let head_before = sandbox.oid(&repo, "HEAD");
    let refs_before = sandbox.git(&repo, &["for-each-ref"]);

    let selected = [
        "modify.txt",
        "staged.txt",
        "new/file.txt",
        "img.bin",
        "pointer.dat",
    ];
    let mut selections: Vec<CandidateSelection> = selected.iter().map(|p| include(p)).collect();
    selections.push(delete("delete.txt"));
    let candidate = build(&sandbox, &repo, &selections);

    assert_eq!(index_bytes(&repo), index_before, "the user's index changed");
    assert_eq!(sandbox.oid(&repo, "HEAD"), head_before);
    assert_eq!(
        sandbox.git(&repo, &["symbolic-ref", "HEAD"]),
        "refs/heads/main"
    );
    assert_eq!(
        sandbox.git(&repo, &["for-each-ref"]),
        refs_before,
        "a ref was created"
    );
    assert_eq!(candidate.base, head_before);
    for path in selected {
        let worktree = std::fs::read(repo.join(path)).unwrap();
        assert_eq!(
            blob_at(&sandbox, &repo, &candidate.tree, path),
            Some(worktree.clone()),
            "{path}"
        );
        let entry = candidate
            .written
            .iter()
            .find(|e| e.path == GitPath::from(path))
            .unwrap();
        assert_eq!(entry.size, worktree.len() as u64);
        assert_eq!(entry.mode, FileMode::REGULAR);
    }
    let flags = |path: &str| {
        let entry = candidate
            .written
            .iter()
            .find(|e| e.path == GitPath::from(path))
            .unwrap();
        (entry.binary, entry.lfs_pointer)
    };
    assert_eq!(flags("img.bin"), (true, false));
    assert_eq!(flags("pointer.dat"), (false, true));
    assert_eq!(flags("modify.txt"), (false, false));
    assert_eq!(candidate.deleted, [GitPath::from("delete.txt")]);
    assert_eq!(
        blob_at(&sandbox, &repo, &candidate.tree, "delete.txt"),
        None
    );
    assert_eq!(blob_at(&sandbox, &repo, &candidate.tree, "skip.txt"), None);
    assert_eq!(
        blob_at(&sandbox, &repo, &candidate.tree, "other.txt"),
        Some(b"other at head\n".to_vec())
    );
    assert_eq!(
        blob_at(&sandbox, &repo, &candidate.tree, "keep.txt"),
        Some(b"keep\n".to_vec())
    );
}

#[test]
fn unsafe_and_unsupported_paths_are_refused() {
    let sandbox = Sandbox::new("candidate-refuse");
    let repo = sandbox.init_repo("repo", &[("a.txt", b"a\n"), ("dir/b.txt", b"b\n")]);
    write(&repo, "big.txt", b"0123456789");
    let base = sandbox.oid(&repo, "HEAD");
    let refusal = |selection: CandidateSelection, limit: u64| {
        let selections = [selection];
        let request = CandidateRequest {
            base: &base,
            selections: &selections,
            max_file_bytes: limit,
        };
        match sandbox.cli.build_candidate_tree(&repo, &request) {
            Err(GitError::UnsupportedPath { problem, .. }) => problem,
            other => panic!("expected a refusal, got {other:?}"),
        }
    };
    assert_eq!(refusal(include("../escape.txt"), 1024), PathProblem::Unsafe);
    assert_eq!(refusal(include(".git/config"), 1024), PathProblem::Unsafe);
    assert_eq!(refusal(delete("dir//b.txt"), 1024), PathProblem::Unsafe);
    assert_eq!(refusal(include("missing.txt"), 1024), PathProblem::Missing);
    assert_eq!(
        refusal(include("dir"), 1024),
        PathProblem::NotAFileOrSymlink
    );
    assert_eq!(refusal(include("big.txt"), 4), PathProblem::TooLarge);
}

/// A path named twice (two includes, an include and a delete) would give
/// a tree that contradicts `CandidateTree.written`: it is refused before
/// anything reaches the object store.
#[test]
fn a_path_selected_twice_is_refused_and_nothing_is_written() {
    let sandbox = Sandbox::new("candidate-duplicate");
    let repo = sandbox.init_repo("repo", &[("a.txt", b"a\n"), ("b.txt", b"b\n")]);
    write(&repo, "a.txt", b"changed, never hashed\n");
    write(&repo, "b.txt", b"also changed, never hashed\n");
    let base = sandbox.oid(&repo, "HEAD");
    let index_before = index_bytes(&repo);
    let cases = [
        [include("b.txt"), include("a.txt"), include("a.txt")],
        [include("b.txt"), include("a.txt"), delete("a.txt")],
        [include("b.txt"), delete("a.txt"), include("a.txt")],
    ];
    for selections in cases {
        let request = CandidateRequest {
            base: &base,
            selections: &selections,
            max_file_bytes: 1024,
        };
        match sandbox.cli.build_candidate_tree(&repo, &request) {
            Err(GitError::InvalidArgument { detail, .. }) => {
                assert!(detail.contains("a.txt"), "{detail}");
            }
            other => panic!("expected a refusal for {selections:?}, got {other:?}"),
        }
    }
    for path in ["a.txt", "b.txt"] {
        let oid = sandbox.git(&repo, &["hash-object", path]);
        let stored = sandbox.try_git(&repo, &["cat-file", "-e", oid.as_str()]);
        assert!(!stored.status.success(), "{path}'s bytes were written");
    }
    assert_eq!(index_bytes(&repo), index_before, "the user's index changed");
}

/// Many files, each written as its own blob: the tree is the one Git
/// itself builds from the same bytes, and `written` keeps selection order.
#[test]
fn a_candidate_of_many_files_is_the_tree_git_builds_from_the_same_bytes() {
    let sandbox = Sandbox::new("candidate-many");
    let repo = sandbox.init_repo("repo", &[("keep.txt", b"keep\n"), ("gone.txt", b"x\n")]);
    let names: Vec<String> = (0..150)
        .rev()
        .map(|n| format!("dir{}/f{n}.txt", n % 7))
        .collect();
    for (n, name) in names.iter().enumerate() {
        write(
            &repo,
            name,
            format!("file {n}\n{}", "z".repeat(n)).as_bytes(),
        );
    }
    let mut selections: Vec<CandidateSelection> = names.iter().map(|p| include(p)).collect();
    selections.push(delete("gone.txt"));
    let candidate = build(&sandbox, &repo, &selections);

    let written: Vec<&GitPath> = candidate.written.iter().map(|e| &e.path).collect();
    let expected: Vec<GitPath> = names.iter().map(|p| GitPath::from(p.as_str())).collect();
    assert_eq!(written, expected.iter().collect::<Vec<_>>());
    assert_eq!(candidate.deleted, [GitPath::from("gone.txt")]);
    for (n, entry) in candidate.written.iter().enumerate() {
        assert_eq!(entry.size, (format!("file {n}\n").len() + n) as u64);
    }
    // The same content staged and written by Git itself.
    sandbox.git(&repo, &["rm", "-q", "gone.txt"]);
    sandbox.git(&repo, &["add", "-A"]);
    let tree = sandbox.git(&repo, &["write-tree"]);
    assert_eq!(candidate.tree.as_str(), tree);
}

/// The blob the candidate stores for `path`.
fn candidate_blob(sandbox: &Sandbox, repo: &Path, path: &str) -> Vec<u8> {
    let candidate = build(sandbox, repo, &[include(path)]);
    blob_at(sandbox, repo, &candidate.tree, path).expect("blob")
}

#[test]
fn autocrlf_stores_line_feeds_as_a_plain_commit_would() {
    let sandbox = Sandbox::new("candidate-autocrlf");
    let repo = sandbox.init_repo("repo", &[("note.txt", b"one\n")]);
    sandbox.git(&repo, &["config", "core.autocrlf", "true"]);
    write(&repo, "note.txt", b"one\r\ntwo\r\n");
    assert_eq!(
        candidate_blob(&sandbox, &repo, "note.txt"),
        b"one\ntwo\n".to_vec()
    );
}

#[test]
fn an_eol_attribute_stores_line_feeds_without_autocrlf() {
    let sandbox = Sandbox::new("candidate-eol-attr");
    let repo = sandbox.init_repo("repo", &[("note.txt", b"one\n")]);
    sandbox.git(&repo, &["config", "core.autocrlf", "false"]);
    write(&repo, ".gitattributes", b"*.txt text eol=lf\n");
    write(&repo, "note.txt", b"one\r\ntwo\r\n");
    assert_eq!(
        candidate_blob(&sandbox, &repo, "note.txt"),
        b"one\ntwo\n".to_vec()
    );
}

#[cfg(unix)]
#[test]
fn a_path_with_a_filter_attribute_is_stored_raw_and_its_filter_never_runs() {
    let sandbox = Sandbox::new("candidate-filter");
    let repo = sandbox.init_repo("repo", &[("keep.txt", b"keep\n")]);
    let marker = sandbox.path("filter-ran");
    let clean = format!("sh -c 'echo clean >> \"{}\"; tr a-z A-Z'", marker.display());
    sandbox.git(&repo, &["config", "filter.fake.clean", clean.as_str()]);
    sandbox.git(&repo, &["config", "core.autocrlf", "true"]);
    write(&repo, ".gitattributes", b"*.big filter=fake\n");
    // Positive control: the filter is live for plain Git.
    write(&repo, "control.big", b"control\n");
    sandbox.git(&repo, &["hash-object", "--path=control.big", "control.big"]);
    assert!(marker.exists(), "the control filter did not run");
    std::fs::remove_file(&marker).unwrap();

    write(&repo, "model.big", b"lower\r\ncase\r\n");
    assert_eq!(
        candidate_blob(&sandbox, &repo, "model.big"),
        b"lower\r\ncase\r\n".to_vec()
    );
    assert!(!marker.exists(), "the clean filter ran");
}

#[cfg(unix)]
#[test]
fn a_filter_driver_named_unspecified_or_unset_never_runs() {
    for name in ["unspecified", "unset"] {
        let sandbox = Sandbox::new(&format!("candidate-filter-{name}"));
        let repo = sandbox.init_repo("repo", &[("keep.txt", b"keep\n")]);
        let marker = sandbox.path("filter-ran");
        let clean = format!("sh -c 'echo clean >> \"{}\"; tr a-z A-Z'", marker.display());
        sandbox.git(
            &repo,
            &["config", &format!("filter.{name}.clean"), clean.as_str()],
        );
        sandbox.git(&repo, &["config", "core.autocrlf", "false"]);
        write(
            &repo,
            ".gitattributes",
            format!("*.big filter={name}\n").as_bytes(),
        );
        write(&repo, "model.big", b"lower\r\ncase\r\n");
        let blob = candidate_blob(&sandbox, &repo, "model.big");
        assert!(!marker.exists(), "the {name} clean filter ran");
        assert!(
            blob == b"lower\r\ncase\r\n".to_vec() || blob == b"lower\ncase\n".to_vec(),
            "the blob is the filter's output for {name}"
        );
    }
}

#[test]
fn a_path_whose_encoding_cannot_be_converted_is_stored_raw() {
    let sandbox = Sandbox::new("candidate-bad-encoding");
    let repo = sandbox.init_repo("repo", &[("keep.txt", b"keep\n")]);
    write(
        &repo,
        ".gitattributes",
        b"*.u16 working-tree-encoding=UTF-16\n",
    );
    // UTF-16 without a BOM: Git refuses to convert it.
    let raw = b"a\0b\0\n\0".to_vec();
    write(&repo, "note.u16", &raw);
    assert_eq!(candidate_blob(&sandbox, &repo, "note.u16"), raw);
}

/// A `git` wrapper whose converting `hash-object --path=...` call fails
/// (exit 1, as Git does for a conversion it cannot make). Only a path with
/// a `working-tree-encoding` is then stored raw; any other path is a
/// [`GitError`], and nothing is written for the failed path.
#[cfg(unix)]
#[test]
fn a_failing_conversion_is_an_error_unless_the_path_has_an_encoding() {
    let sandbox = Sandbox::new("candidate-conversion-fails");
    let repo = sandbox.init_repo("repo", &[("keep.txt", b"keep\n")]);
    write(
        &repo,
        ".gitattributes",
        b"*.u16 working-tree-encoding=UTF-16\n",
    );
    write(&repo, "plain.txt", b"one\r\n");
    write(&repo, "note.u16", b"a\0b\0\n\0");
    let wrapper_dir = sandbox.path("wrapper");
    std::fs::create_dir_all(&wrapper_dir).unwrap();
    crate::exec::unix::script(
        &wrapper_dir.join("git"),
        &format!(
            "case \" $* \" in *\" --path=\"*) cat >/dev/null; echo 'conversion failed' >&2; \
             exit 1 ;;\nesac\nexec '{git}' \"$@\"",
            git = sandbox.cli.program().display(),
        ),
    );
    let cli = sandbox.cli_with_program_dir(&wrapper_dir);
    let base = sandbox.oid(&repo, "HEAD");
    let attempt = |path: &str| {
        let selections = [include(path)];
        cli.build_candidate_tree(
            &repo,
            &CandidateRequest {
                base: &base,
                selections: &selections,
                max_file_bytes: 1024,
            },
        )
    };
    match attempt("plain.txt") {
        Err(GitError::Failed {
            operation, code, ..
        }) => {
            assert_eq!(operation, "hash-object");
            assert_eq!(code, Some(1));
        }
        other => panic!("a failing conversion must be an error, got {other:?}"),
    }
    let encoded = attempt("note.u16").expect("an encoded path falls back to raw bytes");
    assert_eq!(
        blob_at(&sandbox, &repo, &encoded.tree, "note.u16"),
        Some(b"a\0b\0\n\0".to_vec())
    );
}

#[test]
fn text_unset_paths_and_symlinks_keep_their_raw_bytes_under_autocrlf() {
    let sandbox = Sandbox::new("candidate-raw");
    let repo = sandbox.init_repo("repo", &[("keep.txt", b"keep\n")]);
    sandbox.git(&repo, &["config", "core.autocrlf", "true"]);
    write(&repo, ".gitattributes", b"*.dat -text\n*.bin binary\n");
    write(&repo, "a.dat", b"one\r\ntwo\r\n");
    write(&repo, "b.bin", b"one\r\ntwo\r\n");
    assert_eq!(
        candidate_blob(&sandbox, &repo, "a.dat"),
        b"one\r\ntwo\r\n".to_vec()
    );
    assert_eq!(
        candidate_blob(&sandbox, &repo, "b.bin"),
        b"one\r\ntwo\r\n".to_vec()
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("a\r\nb", repo.join("link")).unwrap();
        assert_eq!(candidate_blob(&sandbox, &repo, "link"), b"a\r\nb".to_vec());
    }
}

/// Peak memory stays at one file: each file is read only when its turn
/// comes, after the previous one is in the object store. A `git` wrapper
/// rewrites the second file while the first is hashed; the candidate holds
/// the rewritten bytes.
#[cfg(unix)]
#[test]
fn each_file_is_read_only_after_the_previous_one_is_hashed() {
    let sandbox = Sandbox::new("candidate-streamed");
    let repo = sandbox.init_repo("repo", &[("a.txt", b"a\n"), ("b.txt", b"b\n")]);
    write(&repo, "a.txt", b"first\n");
    write(&repo, "b.txt", b"second, as selected\n");
    let wrapper_dir = sandbox.path("wrapper");
    std::fs::create_dir_all(&wrapper_dir).unwrap();
    let flag = sandbox.path("rewritten");
    crate::exec::unix::script(
        &wrapper_dir.join("git"),
        &format!(
            "case \" $* \" in *\" hash-object \"*)\n  [ -e '{flag}' ] || {{ : > '{flag}'; \
             printf 'second, rewritten\\n' > '{b}'; }} ;;\nesac\nexec '{git}' \"$@\"",
            flag = flag.display(),
            b = repo.join("b.txt").display(),
            git = sandbox.cli.program().display(),
        ),
    );
    let cli = sandbox.cli_with_program_dir(&wrapper_dir);
    assert_eq!(cli.program(), wrapper_dir.join("git"));
    let base = sandbox.oid(&repo, "HEAD");
    let selections = [include("a.txt"), include("b.txt")];
    let candidate = cli
        .build_candidate_tree(
            &repo,
            &CandidateRequest {
                base: &base,
                selections: &selections,
                max_file_bytes: 1024,
            },
        )
        .expect("candidate");
    assert!(flag.exists(), "the wrapper did not run");
    assert_eq!(
        blob_at(&sandbox, &repo, &candidate.tree, "b.txt"),
        Some(b"second, rewritten\n".to_vec())
    );
    assert_eq!(candidate.written[1].size, 18);
}

/// A file is read through directory handles anchored at the repository
/// root, one no-follow component at a time: a parent directory swapped
/// for a symbolic link to an outside directory while candidates are
/// built (another process flips it back and forth, as fast as it can)
/// never makes the build read, and so store, the outside file. A build
/// may fail meanwhile; the outside bytes never become an object.
#[cfg(unix)]
#[test]
fn a_parent_swapped_for_a_link_never_redirects_a_read_outside() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    let sandbox = Sandbox::new("candidate-anchored");
    let repo = sandbox.init_repo("repo", &[("dir/f.txt", b"inside\n")]);
    write(&repo, "dir/f.txt", b"inside, edited\n");
    let outside = sandbox.path("outside");
    write(&outside, "f.txt", b"outside bytes\n");
    let outside_blob = sandbox.git(
        &repo,
        &["hash-object", outside.join("f.txt").to_str().unwrap()],
    );
    let base = sandbox.oid(&repo, "HEAD");
    let (dir, aside) = (repo.join("dir"), repo.join("dir.aside"));
    let stop = Arc::new(AtomicBool::new(false));
    let flipper = {
        let (dir, aside, outside, stop) =
            (dir.clone(), aside.clone(), outside.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                std::fs::rename(&dir, &aside).expect("aside");
                std::os::unix::fs::symlink(&outside, &dir).expect("link");
                std::fs::remove_file(&dir).expect("unlink");
                std::fs::rename(&aside, &dir).expect("back");
            }
        })
    };
    let selections = [include("dir/f.txt")];
    let request = CandidateRequest {
        base: &base,
        selections: &selections,
        max_file_bytes: 1024,
    };
    let deadline = Instant::now() + Duration::from_secs(4);
    let mut built = 0;
    while Instant::now() < deadline && built < 400 {
        let _ = sandbox.cli.build_candidate_tree(&repo, &request);
        built += 1;
    }
    stop.store(true, Ordering::Relaxed);
    flipper.join().expect("flipper");

    let stored = sandbox
        .try_git(&repo, &["cat-file", "-e", outside_blob.as_str()])
        .status
        .success();
    assert!(
        !stored,
        "a read followed the swapped parent ({built} builds)"
    );
}

#[cfg(unix)]
#[test]
fn symlinks_and_executable_bits_are_recorded_and_symlinked_parents_refused() {
    use std::os::unix::fs::PermissionsExt;
    let sandbox = Sandbox::new("candidate-unix");
    let repo = sandbox.init_repo("repo", &[("target.txt", b"t\n")]);
    std::os::unix::fs::symlink("target.txt", repo.join("link")).unwrap();
    write(&repo, "run.sh", b"#!/bin/sh\n");
    std::fs::set_permissions(repo.join("run.sh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::create_dir_all(repo.join("real")).unwrap();
    write(&repo, "real/inside.txt", b"inside\n");
    std::os::unix::fs::symlink("real", repo.join("linkdir")).unwrap();

    let candidate = build(&sandbox, &repo, &[include("link"), include("run.sh")]);
    let mode = |path: &str| {
        candidate
            .written
            .iter()
            .find(|e| e.path == GitPath::from(path))
            .unwrap()
            .mode
    };
    assert_eq!(mode("link"), FileMode::SYMLINK);
    assert_eq!(mode("run.sh"), FileMode::EXECUTABLE);
    assert_eq!(
        blob_at(&sandbox, &repo, &candidate.tree, "link"),
        Some(b"target.txt".to_vec())
    );

    let base = sandbox.oid(&repo, "HEAD");
    let selections = [include("linkdir/inside.txt")];
    let request = CandidateRequest {
        base: &base,
        selections: &selections,
        max_file_bytes: 1024,
    };
    match sandbox.cli.build_candidate_tree(&repo, &request) {
        Err(GitError::UnsupportedPath { problem, .. }) => {
            assert_eq!(problem, PathProblem::BehindSymlink);
        }
        other => panic!("expected a refusal, got {other:?}"),
    }
}

#[test]
fn the_commit_has_the_base_as_parent_and_the_configured_or_fallback_identity() {
    let sandbox = Sandbox::new("commit");
    let repo = sandbox.init_repo("repo", &[("a.txt", b"a\n")]);
    write(&repo, "a.txt", b"handoff\n");
    let candidate = build(&sandbox, &repo, &[include("a.txt")]);
    let base = candidate.base.clone();
    let author = |commit: &ObjectId| {
        sandbox.git(
            &repo,
            &["log", "-1", "--format=%an <%ae>|%cn <%ce>", commit.as_str()],
        )
    };

    let fallback = sandbox
        .cli
        .create_commit(&repo, &candidate.tree, &base, "Omnifrons handoff\n")
        .expect("commit");
    assert_eq!(fallback.identity, CommitIdentity::Fallback);
    let expected = format!("{FALLBACK_IDENTITY_NAME} <{FALLBACK_IDENTITY_EMAIL}>");
    assert_eq!(author(&fallback.commit), format!("{expected}|{expected}"));
    let info = sandbox
        .cli
        .commit_info(&repo, &fallback.commit)
        .expect("info");
    assert_eq!(
        (info.tree, info.parents),
        (candidate.tree.clone(), vec![base.clone()])
    );
    assert_eq!(
        sandbox.git(
            &repo,
            &["log", "-1", "--format=%B", fallback.commit.as_str()]
        ),
        "Omnifrons handoff"
    );

    sandbox.git(&repo, &["config", "user.name", "Configured Person"]);
    sandbox.git(
        &repo,
        &["config", "user.email", "configured@example.invalid"],
    );
    let configured = sandbox
        .cli
        .create_commit(&repo, &candidate.tree, &base, "Omnifrons handoff\n")
        .expect("commit");
    assert_eq!(configured.identity, CommitIdentity::Configured);
    let expected = "Configured Person <configured@example.invalid>";
    assert_eq!(author(&configured.commit), format!("{expected}|{expected}"));
    assert_eq!(sandbox.oid(&repo, "HEAD"), base, "HEAD moved");
}

#[test]
fn a_ref_moves_only_from_the_expected_commit() {
    let sandbox = Sandbox::new("refs-move");
    let repo = sandbox.init_repo("repo", &[("a.txt", b"a\n")]);
    let first = sandbox.oid(&repo, "HEAD");
    write(&repo, "a.txt", b"b\n");
    let candidate = build(&sandbox, &repo, &[include("a.txt")]);
    let second = sandbox
        .cli
        .create_commit(&repo, &candidate.tree, &first, "h")
        .expect("commit")
        .commit;
    let name = "refs/omnifrons/handoffs/agent-1/h2";
    sandbox
        .cli
        .create_ref(&repo, name, &second)
        .expect("create");

    assert_eq!(
        sandbox
            .cli
            .move_ref(&repo, name, &first, &first)
            .expect("move"),
        RefMovement::NotAtExpected {
            current: Some(second.clone())
        }
    );
    assert_eq!(sandbox.oid(&repo, name), second, "the ref moved anyway");
    assert_eq!(
        sandbox
            .cli
            .move_ref(&repo, name, &first, &second)
            .expect("move"),
        RefMovement::Moved
    );
    assert_eq!(sandbox.oid(&repo, name), first);
    assert_eq!(
        sandbox
            .cli
            .move_ref(
                &repo,
                "refs/omnifrons/handoffs/agent-1/none",
                &first,
                &second
            )
            .expect("move absent"),
        RefMovement::NotAtExpected { current: None }
    );
}

#[test]
fn the_ref_is_create_only_and_deleted_only_at_the_expected_commit() {
    let sandbox = Sandbox::new("refs");
    let repo = sandbox.init_repo("repo", &[("a.txt", b"a\n")]);
    let first = sandbox.oid(&repo, "HEAD");
    write(&repo, "a.txt", b"b\n");
    let candidate = build(&sandbox, &repo, &[include("a.txt")]);
    let second = sandbox
        .cli
        .create_commit(&repo, &candidate.tree, &first, "h")
        .expect("commit")
        .commit;
    let name = "refs/omnifrons/handoffs/agent-1/h1";

    assert_eq!(
        sandbox
            .cli
            .create_ref(&repo, name, &second)
            .expect("create"),
        RefCreation::Created
    );
    assert_eq!(
        sandbox
            .cli
            .create_ref(&repo, name, &first)
            .expect("create again"),
        RefCreation::AlreadyExists {
            current: Some(second.clone())
        }
    );
    assert_eq!(sandbox.oid(&repo, name), second, "an existing ref moved");
    assert_eq!(
        sandbox
            .cli
            .list_refs(&repo, "refs/omnifrons/handoffs/")
            .expect("list"),
        [(name.to_owned(), second.clone())]
    );
    assert_eq!(
        sandbox.cli.delete_ref(&repo, name, &first).expect("delete"),
        RefDeletion::NotAtExpected {
            current: Some(second.clone())
        }
    );
    assert_eq!(
        sandbox
            .cli
            .delete_ref(&repo, name, &second)
            .expect("delete"),
        RefDeletion::Deleted
    );
    assert!(
        sandbox
            .cli
            .list_refs(&repo, "refs/omnifrons/handoffs/")
            .expect("list")
            .is_empty()
    );
    for bad in ["HEAD", "refs/a:b", "refs/omnifrons/x/", "-d", "refs/a..b"] {
        assert!(
            matches!(
                sandbox.cli.create_ref(&repo, bad, &second),
                Err(GitError::InvalidArgument { .. })
            ),
            "{bad} accepted"
        );
    }
}
