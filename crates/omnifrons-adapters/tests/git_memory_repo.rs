//! `GitCli` as the memory repository port of "Publish memory" (RSP-001
//! Profile A, delivery 2; `odd/tasks/engram-git-sync-profile.md`, T5b, S4h,
//! S6): commit only `.engram/`, push fast-forward only, fetch the
//! upstream, read the manifest at the upstream head, list the remotes.
//!
//! Real `git` on temporary repositories: a bare "remote" plus clones, never
//! any network. The fixtures are the `GitCli` tests' own sandboxes.

// A test target's root resolves `mod x;` beside itself.
// The shared fixtures serve several test targets; this one uses a subset.
#[allow(dead_code)]
#[path = "git_cli/support.rs"]
mod support;

use std::path::{Path, PathBuf};

use omnifrons_app::memory_repo::{
    COMMIT_MESSAGE, CommitOutcome, ConfirmedCommit, FastForward, FetchOutcome,
    MANIFEST_LIMIT_BYTES, MemoryRepoError, MemoryRepoPort, PushOutcome, PushTarget,
    UpstreamManifest,
};
// Only the Unix-only take-back tests name a cause.
#[cfg(unix)]
use omnifrons_app::memory_repo::PullInterruptedCause as Cause;

use support::{Sandbox, write};

/// A bare remote, the memory repository `work` tracking its `main`, and a
/// second clone `other` that plays another device. `work` and `other` have
/// a Git identity in their local config.
struct Fixture {
    sandbox: Sandbox,
    bare: PathBuf,
    work: PathBuf,
}

impl Fixture {
    fn new(label: &str) -> Self {
        let sandbox = Sandbox::new(label);
        let bare = sandbox.init_bare("remote.git");
        let work = sandbox.init_repo("work", &[("README.md", b"memory\n")]);
        identify(&sandbox, &work);
        sandbox.git(&work, &["remote", "add", "origin", path_str(&bare)]);
        sandbox.git(&work, &["push", "-q", "-u", "origin", "main"]);
        Self {
            sandbox,
            bare,
            work,
        }
    }

    /// Another device: a clone of the remote with its own identity.
    fn other(&self) -> PathBuf {
        let other = self.sandbox.path("other");
        let parent = self.sandbox.path("");
        self.sandbox
            .git(&parent, &["clone", "-q", path_str(&self.bare), "other"]);
        identify(&self.sandbox, &other);
        other
    }

    fn cli(&self) -> &dyn MemoryRepoPort {
        &self.sandbox.cli
    }
}

/// The outcome of a confirmed commit, without its tip.
fn outcome(
    confirmed: Result<ConfirmedCommit, MemoryRepoError>,
) -> Result<CommitOutcome, MemoryRepoError> {
    confirmed.map(|confirmed| confirmed.outcome)
}

fn path_str(path: &Path) -> &str {
    path.to_str().expect("utf-8 path")
}

fn identify(sandbox: &Sandbox, repo: &Path) {
    sandbox.git(repo, &["config", "user.name", "Test User"]);
    sandbox.git(repo, &["config", "user.email", "test@example.invalid"]);
}

/// `repo`'s `HEAD` as a hex string.
fn head(sandbox: &Sandbox, repo: &Path) -> String {
    sandbox.git(repo, &["rev-parse", "--verify", "HEAD"])
}

/// A commit on `repo` adding `.engram/manifest.json` with `bytes`, pushed.
fn publish_manifest(sandbox: &Sandbox, repo: &Path, bytes: &[u8]) {
    write(repo, ".engram/manifest.json", bytes);
    sandbox.git(repo, &["add", "-A"]);
    sandbox.git(repo, &["commit", "-q", "-m", "manifest"]);
    sandbox.git(repo, &["push", "-q", "origin", "main"]);
}

#[test]
fn the_commit_holds_only_engram_and_leaves_everything_else_alone() {
    let f = Fixture::new("commit-scope");
    let s = &f.sandbox;
    write(&f.work, ".engram/manifest.json", b"{}\n");
    write(&f.work, ".engram/chunks/a.jsonl.gz", b"chunk");
    write(&f.work, "README.md", b"dirty\n");
    write(&f.work, "untracked.txt", b"u\n");
    write(&f.work, "staged.txt", b"s\n");
    s.git(&f.work, &["add", "staged.txt"]);
    let before = head(s, &f.work);

    let outcome = f.cli().commit_engram(&f.work).expect("commit");

    let CommitOutcome::Committed(commit) = outcome else {
        panic!("expected a commit, got {outcome:?}");
    };
    assert_eq!(commit, head(s, &f.work));
    assert_ne!(commit, before);
    let files = s.git(&f.work, &["show", "--name-only", "--format=%s", "HEAD"]);
    let mut lines = files.lines();
    assert_eq!(lines.next(), Some(COMMIT_MESSAGE));
    let mut paths: Vec<&str> = lines.filter(|line| !line.is_empty()).collect();
    paths.sort_unstable();
    assert_eq!(
        paths,
        [".engram/chunks/a.jsonl.gz", ".engram/manifest.json"]
    );
    let status = s.git(&f.work, &["status", "--porcelain"]);
    let mut status: Vec<&str> = status.lines().collect();
    status.sort_unstable();
    assert_eq!(
        status,
        [" M README.md", "?? untracked.txt", "A  staged.txt"]
    );
}

#[test]
fn nothing_changed_gives_nothing_to_commit() {
    let f = Fixture::new("commit-nothing");
    let s = &f.sandbox;
    let before = head(s, &f.work);
    // No `.engram` at all.
    assert_eq!(
        f.cli().commit_engram(&f.work),
        Ok(CommitOutcome::NothingToCommit)
    );
    // Dirty files elsewhere do not count.
    write(&f.work, "README.md", b"dirty\n");
    assert_eq!(
        f.cli().commit_engram(&f.work),
        Ok(CommitOutcome::NothingToCommit)
    );
    // An unchanged `.engram` after its commit.
    write(&f.work, ".engram/manifest.json", b"{}\n");
    assert!(matches!(
        f.cli().commit_engram(&f.work),
        Ok(CommitOutcome::Committed(_))
    ));
    let committed = head(s, &f.work);
    assert_eq!(
        f.cli().commit_engram(&f.work),
        Ok(CommitOutcome::NothingToCommit)
    );
    assert_eq!(head(s, &f.work), committed);
    assert_ne!(committed, before);
}

#[test]
fn a_missing_identity_is_its_own_error_and_commits_nothing() {
    let sandbox = Sandbox::new("commit-identity");
    let repo = sandbox.init_repo("work", &[("README.md", b"memory\n")]);
    write(&repo, ".engram/manifest.json", b"{}\n");
    let before = head(&sandbox, &repo);

    let result = sandbox.cli.commit_engram(&repo);

    assert_eq!(result, Err(MemoryRepoError::NoIdentity));
    assert_eq!(head(&sandbox, &repo), before);
    assert_eq!(
        sandbox.git(&repo, &["diff", "--cached", "--name-only"]),
        "",
        "a refused commit stages nothing"
    );
}

#[test]
fn a_subdirectory_of_a_repository_is_not_the_memory_repository() {
    let f = Fixture::new("commit-subdir");
    let sub = f.work.join("nested");
    std::fs::create_dir_all(&sub).expect("nested");
    write(&sub, ".engram/manifest.json", b"{}\n");
    assert_eq!(
        f.cli().commit_engram(&sub),
        Err(MemoryRepoError::NotARepository)
    );
    let plain = f.sandbox.path("plain");
    std::fs::create_dir_all(&plain).expect("plain");
    assert_eq!(
        f.cli().commit_engram(&plain),
        Err(MemoryRepoError::NotARepository)
    );
}

#[test]
fn a_push_fast_forwards_and_a_repeat_is_up_to_date() {
    let f = Fixture::new("push-ff");
    let s = &f.sandbox;
    write(&f.work, ".engram/manifest.json", b"{}\n");
    f.cli().commit_engram(&f.work).expect("commit");

    assert_eq!(f.cli().push_current(&f.work), Ok(PushOutcome::Pushed));
    assert_eq!(head(s, &f.bare), head(s, &f.work));

    assert_eq!(f.cli().push_current(&f.work), Ok(PushOutcome::UpToDate));
}

#[test]
fn a_push_to_a_remote_that_is_ahead_is_rejected_and_never_forced() {
    let f = Fixture::new("push-ahead");
    let s = &f.sandbox;
    let other = f.other();
    write(&other, "elsewhere.txt", b"other device\n");
    s.git(&other, &["add", "-A"]);
    s.git(&other, &["commit", "-q", "-m", "ahead"]);
    s.git(&other, &["push", "-q", "origin", "main"]);
    let remote_tip = head(s, &f.bare);

    write(&f.work, ".engram/manifest.json", b"{}\n");
    f.cli().commit_engram(&f.work).expect("commit");
    let result = f.cli().push_current(&f.work);

    assert_eq!(result, Err(MemoryRepoError::NonFastForward));
    assert_eq!(head(s, &f.bare), remote_tip, "the remote is untouched");
}

#[test]
fn a_branch_without_an_upstream_has_its_own_outcome() {
    let sandbox = Sandbox::new("no-upstream");
    let repo = sandbox.init_repo("work", &[("README.md", b"memory\n")]);
    identify(&sandbox, &repo);
    assert_eq!(sandbox.cli.push_current(&repo), Ok(PushOutcome::NoUpstream));
    assert_eq!(
        sandbox.cli.fetch_upstream(&repo),
        Ok(FetchOutcome::NoUpstream)
    );
    assert_eq!(
        sandbox.cli.manifest_at_upstream(&repo),
        Ok(UpstreamManifest::NoUpstream)
    );
    // A detached `HEAD` has none either.
    sandbox.git(&repo, &["checkout", "-q", "--detach"]);
    assert_eq!(sandbox.cli.push_current(&repo), Ok(PushOutcome::NoUpstream));
}

#[test]
fn a_fetch_updates_the_tracking_ref() {
    let f = Fixture::new("fetch");
    let s = &f.sandbox;
    let before = s.git(&f.work, &["rev-parse", "refs/remotes/origin/main"]);
    let other = f.other();
    publish_manifest(s, &other, b"{\"v\":1}\n");
    let tip = head(s, &other);
    assert_ne!(before, tip);

    let outcome = f.cli().fetch_upstream(&f.work);

    assert_eq!(outcome, Ok(FetchOutcome::Fetched(tip.clone())));
    assert_eq!(
        s.git(&f.work, &["rev-parse", "refs/remotes/origin/main"]),
        tip
    );
    // The worktree and the branch did not move.
    assert_eq!(s.git(&f.work, &["rev-parse", "HEAD"]), before);
}

/// Fetch, then fast-forward: the branch, its index and its working tree
/// move to the fetched upstream head (Receive's pull), never through a merge
/// commit.
#[test]
fn a_fast_forward_moves_the_branch_to_the_fetched_head() {
    let f = Fixture::new("ff-advance");
    let s = &f.sandbox;
    let other = f.other();
    publish_manifest(s, &other, b"{\"v\":2}\n");
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    assert_eq!(
        f.cli().fast_forward(&f.work, &tip),
        Ok(FastForward::Advanced)
    );
    assert_eq!(head(s, &f.work), tip);
    assert_eq!(
        std::fs::read(f.work.join(".engram/manifest.json")).expect("manifest"),
        b"{\"v\":2}\n"
    );
    assert_eq!(s.git(&f.work, &["status", "--porcelain"]), "");
    // Again: nothing to move.
    assert_eq!(
        f.cli().fast_forward(&f.work, &tip),
        Ok(FastForward::UpToDate)
    );
}

/// A branch already at or ahead of the fetched head (unpushed local
/// commits) is up to date: nothing moves.
#[test]
fn a_branch_ahead_of_the_fetched_head_is_up_to_date() {
    let f = Fixture::new("ff-ahead");
    let s = &f.sandbox;
    let upstream = s.git(&f.work, &["rev-parse", "refs/remotes/origin/main"]);
    write(&f.work, ".engram/manifest.json", b"{\"local\":1}\n");
    s.git(&f.work, &["add", "-A"]);
    s.git(&f.work, &["commit", "-q", "-m", "local"]);
    let local = head(s, &f.work);
    assert_eq!(
        f.cli().fast_forward(&f.work, &upstream),
        Ok(FastForward::UpToDate)
    );
    assert_eq!(head(s, &f.work), local);
}

/// A branch that diverged from the fetched head is refused, never merged or
/// rewritten, and nothing moves.
#[test]
fn a_diverged_branch_is_refused_and_nothing_moves() {
    let f = Fixture::new("ff-diverged");
    let s = &f.sandbox;
    let other = f.other();
    publish_manifest(s, &other, b"{\"remote\":1}\n");
    write(&f.work, "local.txt", b"local\n");
    s.git(&f.work, &["add", "local.txt"]);
    s.git(&f.work, &["commit", "-q", "-m", "local"]);
    let local = head(s, &f.work);
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    assert_eq!(
        f.cli().fast_forward(&f.work, &tip),
        Err(MemoryRepoError::Diverged)
    );
    assert_eq!(head(s, &f.work), local);
}

/// The user's Git configuration never changes what the pull does
/// (Codex review of #300): with `merge.autoStash`, local changes in the way
/// are still refused, never stashed and reapplied with conflicts; nothing
/// moves and no stash is left.
#[test]
fn an_autostash_configuration_never_stashes_local_changes() {
    let f = Fixture::new("ff-autostash");
    let s = &f.sandbox;
    // Both clones track the manifest; the other one publishes a new one
    // while this one edits it without publishing (a tracked change).
    publish_manifest(s, &f.work, b"{\"base\":1}\n");
    let other = f.other();
    publish_manifest(s, &other, b"{\"remote\":1}\n");
    let before = head(s, &f.work);
    write(&f.work, ".engram/manifest.json", b"{\"mine\":1}\n");
    s.git(&f.work, &["config", "merge.autoStash", "true"]);
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    assert_eq!(
        f.cli().fast_forward(&f.work, &tip),
        Err(MemoryRepoError::LocalChanges)
    );
    assert_eq!(head(s, &f.work), before);
    assert_eq!(
        std::fs::read(f.work.join(".engram/manifest.json")).expect("manifest"),
        b"{\"mine\":1}\n",
        "the user's change is kept"
    );
    assert_eq!(
        s.git(&f.work, &["ls-files", "--unmerged"]),
        "",
        "no conflict"
    );
    assert_eq!(s.git(&f.work, &["stash", "list"]), "", "no stash left");
}

/// A local file Git ignores, which the pull would bring in as tracked, is
/// refused as local changes and kept, never overwritten (Codex review of
/// #300).
#[test]
fn an_ignored_local_file_the_pull_would_overwrite_is_refused() {
    let f = Fixture::new("ff-ignored");
    let s = &f.sandbox;
    let other = f.other();
    write(&other, "notes.txt", b"theirs\n");
    publish_manifest(s, &other, b"{\"remote\":1}\n");
    write(&f.work, ".git/info/exclude", b"notes.txt\n");
    write(&f.work, "notes.txt", b"mine\n");
    let before = head(s, &f.work);
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    assert_eq!(
        f.cli().fast_forward(&f.work, &tip),
        Err(MemoryRepoError::LocalChanges)
    );
    assert_eq!(head(s, &f.work), before);
    assert_eq!(
        std::fs::read(f.work.join("notes.txt")).expect("notes"),
        b"mine\n",
        "the ignored file is kept"
    );
}

/// A configured `--squash` merge option never leaves the branch behind
/// while the working tree moves: the branch advances to the fetched head
/// (Codex review of #300).
#[test]
fn a_squash_merge_option_still_advances_the_branch() {
    let f = Fixture::new("ff-squash");
    let s = &f.sandbox;
    let other = f.other();
    publish_manifest(s, &other, b"{\"remote\":1}\n");
    s.git(&f.work, &["config", "branch.main.mergeOptions", "--squash"]);
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    assert_eq!(
        f.cli().fast_forward(&f.work, &tip),
        Ok(FastForward::Advanced)
    );
    assert_eq!(head(s, &f.work), tip, "the branch moved");
    assert_eq!(
        s.git(&f.work, &["status", "--porcelain"]),
        "",
        "nothing staged"
    );
}

/// A branch ref locked by another Git process (or left locked by one that
/// was killed) makes the merge write the index and working tree and then
/// fail to move the branch: the checkout is taken back, so nothing moves,
/// and the answer is `Busy` (Codex review of #300).
#[test]
fn a_locked_branch_ref_is_busy_and_the_checkout_is_taken_back() {
    let f = Fixture::new("ff-ref-lock");
    let s = &f.sandbox;
    let other = f.other();
    publish_manifest(s, &other, b"{\"remote\":1}\n");
    write(&f.work, "unrelated.txt", b"mine\n");
    write(&f.work, "README.md", b"my edit\n");
    let before = head(s, &f.work);
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    write(&f.work, ".git/refs/heads/main.lock", b"");
    assert_eq!(
        f.cli().fast_forward(&f.work, &tip),
        Err(MemoryRepoError::Busy)
    );
    assert_eq!(head(s, &f.work), before);
    let status = s.git(&f.work, &["status", "--porcelain"]);
    let mut lines: Vec<&str> = status.lines().collect();
    lines.sort_unstable();
    assert_eq!(
        lines,
        [" M README.md", "?? unrelated.txt"],
        "nothing staged or changed but the user's own files"
    );
    assert_eq!(
        std::fs::read(f.work.join("README.md")).expect("README"),
        b"my edit\n",
        "a tracked change of the user's survives the take-back"
    );
    assert!(
        !f.work.join(".engram/manifest.json").exists(),
        "no pulled manifest"
    );

    std::fs::remove_file(f.work.join(".git/refs/heads/main.lock")).expect("lock released");
    assert_eq!(
        f.cli().fast_forward(&f.work, &tip),
        Ok(FastForward::Advanced)
    );
    assert_eq!(
        std::fs::read(f.work.join("unrelated.txt")).expect("kept"),
        b"mine\n"
    );
}

/// A directory made read-only for the test, writable again on drop so the
/// sandbox can be removed even when an assertion fails.
#[cfg(unix)]
struct ReadOnlyDir(PathBuf);

#[cfg(unix)]
impl ReadOnlyDir {
    /// Make `dir` read-only (`0555`). `None`, with the reason printed, when
    /// a file can still be created in it: a directory permission does not
    /// stop root, so the failure this models cannot be made there.
    fn new(dir: PathBuf) -> Option<Self> {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555))
            .expect("make the directory read-only");
        let guard = Self(dir);
        let probe = guard.0.join(".write-probe");
        if std::fs::write(&probe, b"").is_ok() {
            let _ = std::fs::remove_file(&probe);
            eprintln!("skipped: a read-only directory does not stop this user (root)");
            return None;
        }
        Some(guard)
    }
}

#[cfg(unix)]
impl Drop for ReadOnlyDir {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
    }
}

/// A pull whose checkout fails after it wrote other paths (#317): `other`
/// modifies `a/mod.txt`, adds `b/new.txt` (both in writable directories)
/// and adds `z/added.txt`, the one `z` being read-only. Git checks out in
/// path order, so the first two are written before the third fails.
#[cfg(unix)]
#[test]
fn a_fast_forward_that_fails_mid_checkout_is_taken_back_whole() {
    let f = Fixture::new("ff-mid-checkout");
    let s = &f.sandbox;
    write(&f.work, "a/mod.txt", b"one\n");
    write(&f.work, "z/keep.txt", b"keep\n");
    s.git(&f.work, &["add", "-A"]);
    s.git(&f.work, &["commit", "-q", "-m", "tracked"]);
    s.git(&f.work, &["push", "-q", "origin", "main"]);
    let other = f.other();
    write(&other, "a/mod.txt", b"two\n");
    write(&other, "b/new.txt", b"new\n");
    write(&other, "z/added.txt", b"added\n");
    s.git(&other, &["add", "-A"]);
    s.git(&other, &["commit", "-q", "-m", "remote"]);
    s.git(&other, &["push", "-q", "origin", "main"]);
    let before = head(s, &f.work);
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    let Some(_read_only) = ReadOnlyDir::new(f.work.join("z")) else {
        return;
    };

    let answer = f.cli().fast_forward(&f.work, &tip);

    assert_eq!(answer, Err(MemoryRepoError::PullFailed));
    assert_eq!(head(s, &f.work), before, "the branch did not move");
    assert_eq!(
        s.git(&f.work, &["status", "--porcelain"]),
        "",
        "the added path is gone and the modified one is back"
    );
    assert_eq!(
        std::fs::read(f.work.join("a/mod.txt")).expect("modified path"),
        b"one\n"
    );
    assert!(
        !f.work.join("b/new.txt").exists(),
        "the added path is removed"
    );
}

/// #317: the take-back of a failed fast-forward touches only what the pull
/// wrote. A local edit of a path the pull does not change, untracked files
/// (one in a directory the pull adds a file to) and an untracked symlink
/// all survive.
#[cfg(unix)]
#[test]
fn a_failed_fast_forward_keeps_every_local_file_it_did_not_pull() {
    let f = Fixture::new("ff-keeps-local");
    let s = &f.sandbox;
    write(&f.work, "a/mod.txt", b"one\n");
    write(&f.work, "a/mine.txt", b"mine\n");
    write(&f.work, "z/keep.txt", b"keep\n");
    s.git(&f.work, &["add", "-A"]);
    s.git(&f.work, &["commit", "-q", "-m", "tracked"]);
    s.git(&f.work, &["push", "-q", "origin", "main"]);
    let other = f.other();
    write(&other, "a/mod.txt", b"two\n");
    write(&other, "b/new.txt", b"new\n");
    write(&other, "z/added.txt", b"added\n");
    s.git(&other, &["add", "-A"]);
    s.git(&other, &["commit", "-q", "-m", "remote"]);
    s.git(&other, &["push", "-q", "origin", "main"]);
    let before = head(s, &f.work);
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    write(&f.work, "a/mine.txt", b"my edit\n");
    write(&f.work, "untracked.txt", b"u1\n");
    write(&f.work, "b/other-untracked.txt", b"u2\n");
    std::os::unix::fs::symlink("a/mine.txt", f.work.join("lnk")).expect("symlink");
    let Some(_read_only) = ReadOnlyDir::new(f.work.join("z")) else {
        return;
    };

    assert_eq!(
        f.cli().fast_forward(&f.work, &tip),
        Err(MemoryRepoError::PullFailed)
    );

    assert_eq!(head(s, &f.work), before, "the branch did not move");
    let read = |path: &str| std::fs::read(f.work.join(path)).expect(path);
    assert_eq!(read("a/mine.txt"), b"my edit\n", "the local edit");
    assert_eq!(read("untracked.txt"), b"u1\n");
    assert_eq!(read("b/other-untracked.txt"), b"u2\n");
    assert_eq!(
        std::fs::read_link(f.work.join("lnk")).expect("the symlink stays"),
        Path::new("a/mine.txt")
    );
    assert!(
        !f.work.join("b/new.txt").exists(),
        "the added path is removed"
    );
    assert_eq!(
        read("a/mod.txt"),
        b"one\n",
        "the pulled path is back to head"
    );
}

/// A `git` wrapper in `dir_name` whose fast-forward merge runs `merge_body`
/// and then exits with `exit_code`, `other_cases` being further `case` arms
/// of the wrapper script, everything else going to the real Git.
#[cfg(unix)]
fn failing_merge_git(
    s: &Sandbox,
    dir_name: &str,
    merge_body: &str,
    exit_code: u8,
    other_cases: &str,
) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = s.path(dir_name);
    std::fs::create_dir_all(&dir).expect("wrapper dir");
    let wrapper = dir.join("git");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nREAL='{real}'\ncase \" $* \" in\n  *\" merge \"*\"--ff-only\"*)\n    \
             {merge_body}\n    exit {exit_code} ;;\n{other_cases}esac\nexec \"$REAL\" \"$@\"\n",
            real = s.cli.program().display(),
        ),
    )
    .expect("wrapper");
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).expect("mode");
    dir
}

/// A fixture whose upstream adds `added.txt` (`theirs`) and changes the
/// manifest, fetched: the work repository and the fetched head.
#[cfg(unix)]
fn pull_adding_a_file(label: &str) -> (Fixture, String, String) {
    let f = Fixture::new(label);
    let s = &f.sandbox;
    publish_manifest(s, &f.work, b"{\"base\":1}\n");
    let other = f.other();
    write(&other, "added.txt", b"theirs\n");
    publish_manifest(s, &other, b"{\"remote\":1}\n");
    let before = head(s, &f.work);
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    (f, before, tip)
}

/// #317 (review): a merge that fails on a lock another Git process holds
/// takes back with the two-tree switch alone, which touches nothing while
/// that process holds the index lock. A file at an added path is then the
/// other process's own (a concurrent pull of the same upstream), never
/// removed.
#[cfg(unix)]
#[test]
fn a_merge_failing_on_a_held_index_lock_never_removes_a_file_it_did_not_write() {
    let (f, before, tip) = pull_adding_a_file("ff-lock-keeps-files");
    let s = &f.sandbox;
    write(&f.work, ".git/index.lock", b"");
    let wrapper = failing_merge_git(
        s,
        "lock-git",
        "printf 'theirs\\n' > added.txt\n    \
         echo \"fatal: Unable to create '$PWD/.git/index.lock': File exists.\" >&2",
        128,
        "",
    );
    let cli = s.cli_with_program_dir(&wrapper);

    assert_eq!(cli.fast_forward(&f.work, &tip), Err(MemoryRepoError::Busy));

    assert_eq!(head(s, &f.work), before);
    assert_eq!(
        std::fs::read(f.work.join("added.txt")).expect("the other process's file stays"),
        b"theirs\n"
    );
}

/// #317 (review): a file at an added path whose content is not the pulled
/// blob is not the merge's: it stays, and the answer says the repository
/// needs a look.
#[cfg(unix)]
#[test]
fn a_failed_fast_forward_leaves_an_added_path_holding_other_content() {
    let (f, before, tip) = pull_adding_a_file("ff-other-content");
    let s = &f.sandbox;
    let wrapper = failing_merge_git(
        s,
        "other-content-git",
        "printf 'someone else\\n' > added.txt\n    echo 'error: unable to write' >&2",
        1,
        "",
    );
    let cli = s.cli_with_program_dir(&wrapper);

    assert_eq!(
        cli.fast_forward(&f.work, &tip),
        Err(MemoryRepoError::PullInterrupted(Cause::ContentMismatch))
    );

    assert_eq!(head(s, &f.work), before);
    assert_eq!(
        std::fs::read(f.work.join("added.txt")).expect("the file stays"),
        b"someone else\n"
    );
}

/// The same for a merge cut off at its deadline: the take-back is shared.
#[cfg(unix)]
#[test]
fn a_cut_off_fast_forward_leaves_an_added_path_holding_other_content() {
    let (f, before, tip) = pull_adding_a_file("ff-cut-off-other-content");
    let s = &f.sandbox;
    let hanging = s.cli_with_program_dir_and_timeout(
        &hanging_git(
            s,
            "other-content-hang",
            "printf 'someone else\\n' > added.txt",
        ),
        std::time::Duration::from_secs(5),
    );

    assert_eq!(
        hanging.fast_forward(&f.work, &tip),
        Err(MemoryRepoError::PullInterrupted(Cause::ContentMismatch))
    );

    assert_eq!(head(s, &f.work), before);
    assert_eq!(
        std::fs::read(f.work.join("added.txt")).expect("the file stays"),
        b"someone else\n"
    );
}

/// #317 (review): the merge writes a file through Git's own checkout
/// conversions (here `core.autocrlf`), so the take-back must map the
/// on-disk bytes back to the blob before it compares: the file the merge
/// wrote as CRLF is removed, one holding other content after the
/// conversion stays.
#[cfg(unix)]
#[test]
fn the_take_back_compares_added_files_as_the_checkout_converted_them() {
    let f = Fixture::new("ff-crlf");
    let s = &f.sandbox;
    write(&f.work, "z/keep.txt", b"keep\n");
    s.git(&f.work, &["add", "-A"]);
    s.git(&f.work, &["commit", "-q", "-m", "tracked"]);
    s.git(&f.work, &["push", "-q", "origin", "main"]);
    let other = f.other();
    write(&other, "b/new.txt", b"line\n");
    write(&other, "z/added.txt", b"added\n");
    s.git(&other, &["add", "-A"]);
    s.git(&other, &["commit", "-q", "-m", "remote"]);
    s.git(&other, &["push", "-q", "origin", "main"]);
    s.git(&f.work, &["config", "core.autocrlf", "true"]);
    let before = head(s, &f.work);
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    let Some(read_only) = ReadOnlyDir::new(f.work.join("z")) else {
        return;
    };

    assert_eq!(
        f.cli().fast_forward(&f.work, &tip),
        Err(MemoryRepoError::PullFailed)
    );

    assert_eq!(head(s, &f.work), before);
    assert!(
        !f.work.join("b/new.txt").exists(),
        "the CRLF file the merge wrote is removed"
    );
    drop(read_only);
}

/// The other half of the CRLF comparison needs no read-only directory, so it
/// runs for every user, root included: a file at an added path whose content
/// differs after the checkout's conversion is not the merge's and stays.
#[cfg(unix)]
#[test]
fn content_that_differs_after_crlf_conversion_stays() {
    let (g, before, tip) = pull_adding_a_file("ff-crlf-other");
    let s = &g.sandbox;
    s.git(&g.work, &["config", "core.autocrlf", "true"]);
    let wrapper = failing_merge_git(
        s,
        "crlf-other-git",
        "printf 'someone else\\r\\n' > added.txt\n    echo 'error: unable to write' >&2",
        1,
        "",
    );
    let cli = s.cli_with_program_dir(&wrapper);
    assert_eq!(
        cli.fast_forward(&g.work, &tip),
        Err(MemoryRepoError::PullInterrupted(Cause::ContentMismatch))
    );
    assert_eq!(head(s, &g.work), before);
    assert_eq!(
        std::fs::read(g.work.join("added.txt")).expect("the file stays"),
        b"someone else\r\n"
    );
}

/// The same CRLF file, whose conversion gives the pulled blob, is taken
/// back when a wrapper's merge writes it and fails.
#[cfg(unix)]
#[test]
fn a_crlf_file_the_merge_wrote_is_removed_by_the_take_back() {
    let (f, before, tip) = pull_adding_a_file("ff-crlf-wrapper");
    let s = &f.sandbox;
    s.git(&f.work, &["config", "core.autocrlf", "true"]);
    let wrapper = failing_merge_git(
        s,
        "crlf-git",
        "printf 'theirs\\r\\n' > added.txt\n    echo 'error: unable to write' >&2",
        1,
        "",
    );
    let cli = s.cli_with_program_dir(&wrapper);

    assert_eq!(
        cli.fast_forward(&f.work, &tip),
        Err(MemoryRepoError::PullFailed)
    );

    assert_eq!(head(s, &f.work), before);
    assert!(!f.work.join("added.txt").exists());
}

/// #317 (review): a merge that failed on a lock, whose take-back switch
/// then fails without meeting a lock, may have left the pull checked out:
/// the repository needs a look, never a plain "busy".
#[cfg(unix)]
#[test]
fn a_lock_failure_whose_switch_fails_is_interrupted_not_busy() {
    let (f, before, tip) = pull_adding_a_file("ff-lock-switch-fails");
    let s = &f.sandbox;
    let wrapper = failing_merge_git(
        s,
        "lock-switch-git",
        "echo \"fatal: Unable to create '$PWD/.git/refs/heads/main.lock': File exists.\" >&2",
        128,
        "  *\" read-tree \"*)\n    echo 'fatal: unable to switch' >&2\n    exit 128 ;;\n",
    );
    let cli = s.cli_with_program_dir(&wrapper);

    assert_eq!(
        cli.fast_forward(&f.work, &tip),
        Err(MemoryRepoError::PullInterrupted(Cause::LockSwitchFailed))
    );
    assert_eq!(head(s, &f.work), before);
}

/// #317: when the take-back itself cannot complete, the answer is
/// `PullInterrupted`, with what could be taken back taken back. The merge
/// is a `git` wrapper that writes an added path and fails, and whose
/// `checkout-index` (the last step of the take-back) fails too.
#[cfg(unix)]
#[test]
fn a_failed_fast_forward_whose_take_back_cannot_complete_is_interrupted() {
    use std::os::unix::fs::PermissionsExt as _;

    let f = Fixture::new("ff-take-back-fails");
    let s = &f.sandbox;
    publish_manifest(s, &f.work, b"{\"base\":1}\n");
    let other = f.other();
    publish_manifest(s, &other, b"{\"remote\":2}\n");
    write(&other, "added.txt", b"added\n");
    s.git(&other, &["add", "-A"]);
    s.git(&other, &["commit", "-q", "-m", "added"]);
    s.git(&other, &["push", "-q", "origin", "main"]);
    let before = head(s, &f.work);
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    let wrapper_dir = s.path("failing-git");
    std::fs::create_dir_all(&wrapper_dir).expect("wrapper dir");
    let wrapper = wrapper_dir.join("git");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nREAL='{real}'\ncase \" $* \" in\n  *\" merge \"*\"--ff-only\"*)\n    \
             printf 'added\\n' > added.txt\n    echo 'error: unable to write' >&2\n    \
             exit 1 ;;\n  *\" checkout-index \"*)\n    exit 1 ;;\nesac\n\
             exec \"$REAL\" \"$@\"\n",
            real = s.cli.program().display(),
        ),
    )
    .expect("wrapper");
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).expect("mode");
    let cli = s.cli_with_program_dir(&wrapper_dir);

    assert_eq!(
        cli.fast_forward(&f.work, &tip),
        Err(MemoryRepoError::PullInterrupted(Cause::RestoreIncomplete))
    );
    assert_eq!(head(s, &f.work), before, "the branch did not move");
    assert!(
        !f.work.join("added.txt").exists(),
        "the added path is removed before the step that failed"
    );
}

/// A local change on a path the pull changes is refused even when it
/// already holds the incoming content, staged or not, with the branch ref
/// free or locked: the take-back after a failed branch update could not
/// tell it from what the merge wrote, so it is never at stake (Codex review
/// of #300).
#[test]
fn a_local_change_matching_the_pull_is_refused_and_kept() {
    for (label, stage, lock) in [
        ("staged", true, false),
        ("staged-locked", true, true),
        ("unstaged", false, false),
    ] {
        let f = Fixture::new(&format!("ff-matching-{label}"));
        let s = &f.sandbox;
        publish_manifest(s, &f.work, b"{\"base\":1}\n");
        let other = f.other();
        publish_manifest(s, &other, b"{\"remote\":1}\n");
        let before = head(s, &f.work);
        write(&f.work, ".engram/manifest.json", b"{\"remote\":1}\n");
        if stage {
            s.git(&f.work, &["add", ".engram/manifest.json"]);
        }
        let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
            panic!("fetched");
        };
        if lock {
            write(&f.work, ".git/refs/heads/main.lock", b"");
        }
        assert_eq!(
            f.cli().fast_forward(&f.work, &tip),
            Err(MemoryRepoError::LocalChanges),
            "{label}"
        );
        assert_eq!(head(s, &f.work), before, "{label}");
        let expected = if stage {
            "M  .engram/manifest.json"
        } else {
            " M .engram/manifest.json"
        };
        assert_eq!(
            s.git(&f.work, &["status", "--porcelain"]),
            expected,
            "{label}: the user's change is kept as it was"
        );
    }
}

/// A branch named `index` whose ref is locked is still taken back: Git's
/// message names `refs/heads/index.lock`, which is not the index lock
/// (#305).
#[test]
fn a_locked_ref_of_a_branch_named_index_is_taken_back() {
    let f = Fixture::new("ff-index-branch");
    let s = &f.sandbox;
    let other = f.other();
    publish_manifest(s, &other, b"{\"remote\":1}\n");
    s.git(&f.work, &["branch", "-m", "main", "index"]);
    let before = head(s, &f.work);
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    write(&f.work, ".git/refs/heads/index.lock", b"");
    assert_eq!(
        f.cli().fast_forward(&f.work, &tip),
        Err(MemoryRepoError::Busy)
    );
    assert_eq!(head(s, &f.work), before);
    assert_eq!(
        s.git(&f.work, &["status", "--porcelain"]),
        "",
        "the checkout was taken back"
    );
    assert!(!f.work.join(".engram/manifest.json").exists());
}

/// A `git` first on `PATH` that runs the real one, except for the
/// fast-forward merge: that writes part of the pull, takes the index lock
/// and hangs until its deadline kills it, as a merge cut off mid-checkout
/// would leave the repository.
#[cfg(unix)]
fn hanging_merge_git(s: &Sandbox) -> PathBuf {
    hanging_git(s, "hanging-git", HANGING_PARTIAL)
}

/// What a merge cut off mid-checkout leaves: part of the pull written, the
/// index lock it took.
#[cfg(unix)]
const HANGING_PARTIAL: &str = "printf '{\"partial\":1}\\n' > .engram/manifest.json\n    \
     : > .git/index.lock\n    printf 'theirs\\n' > added.txt";

/// What a merge cut off after it wrote the index and the working tree, and
/// before it moved the branch, leaves: the checkout of `commit` complete.
#[cfg(unix)]
const HANGING_SWITCHED: &str = "for last; do :; done\n    \
     \"$REAL\" read-tree -m -u HEAD \"$last\"";

/// A wrapper `git` in `dir_name` that runs `merge_body` for the
/// fast-forward merge, then hangs until killed.
#[cfg(unix)]
fn hanging_git(s: &Sandbox, dir_name: &str, merge_body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let real = std::env::split_paths(&std::env::var_os("PATH").expect("PATH"))
        .map(|dir| dir.join("git"))
        .find(|candidate| candidate.is_file())
        .expect("git on PATH");
    let dir = s.path(dir_name);
    std::fs::create_dir_all(&dir).expect("wrapper dir");
    let script = format!(
        "#!/bin/sh\nREAL='{}'\ncase \" $* \" in\n  *\" merge \"*\"--ff-only\"*)\n    \
         {merge_body}\n    exec sleep 60 ;;\nesac\nexec \"$REAL\" \"$@\"\n",
        real.display()
    );
    let wrapper = dir.join("git");
    std::fs::write(&wrapper, script).expect("wrapper");
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).expect("mode");
    dir
}

/// A fast-forward cut off at its deadline, killed mid-checkout with the
/// index lock it took and part of the pull written, is taken back: the lock
/// only the killed merge held is removed, what it wrote goes back to `head`
/// (a pulled file restored, an added one removed), the user's own file is
/// kept, nothing moves, and the answer says the pull was interrupted. A
/// later fast-forward completes (#306).
#[cfg(unix)]
#[test]
fn a_fast_forward_cut_off_at_its_deadline_is_taken_back() {
    let f = Fixture::new("ff-cut-off");
    let s = &f.sandbox;
    publish_manifest(s, &f.work, b"{\"base\":1}\n");
    let other = f.other();
    write(&other, "added.txt", b"theirs\n");
    publish_manifest(s, &other, b"{\"remote\":1}\n");
    write(&f.work, "unrelated.txt", b"mine\n");
    let before = head(s, &f.work);
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    let hanging = s
        .cli_with_program_dir_and_timeout(&hanging_merge_git(s), std::time::Duration::from_secs(5));

    assert_eq!(
        hanging.fast_forward(&f.work, &tip),
        Err(MemoryRepoError::PullInterrupted(Cause::CutOff))
    );
    assert_eq!(head(s, &f.work), before);
    assert!(
        !f.work.join(".git/index.lock").exists(),
        "the killed merge's lock is gone"
    );
    assert_eq!(
        std::fs::read(f.work.join(".engram/manifest.json")).expect("manifest"),
        b"{\"base\":1}\n",
        "the pulled file is back at head"
    );
    assert!(!f.work.join("added.txt").exists(), "the added file is gone");
    assert_eq!(
        s.git(&f.work, &["status", "--porcelain"]),
        "?? unrelated.txt"
    );

    assert_eq!(
        f.cli().fast_forward(&f.work, &tip),
        Ok(FastForward::Advanced),
        "a later fast-forward completes"
    );
}

/// A fast-forward cut off after it wrote the index and the working tree
/// of `commit`, and before it moved the branch, is taken back by the
/// reverse switch: nothing moves and the pull reads as interrupted (#306,
/// review of 5d1a30c).
#[cfg(unix)]
#[test]
fn a_fast_forward_cut_off_after_its_checkout_is_taken_back() {
    let f = Fixture::new("ff-cut-off-switched");
    let s = &f.sandbox;
    publish_manifest(s, &f.work, b"{\"base\":1}\n");
    let other = f.other();
    write(&other, "added.txt", b"theirs\n");
    publish_manifest(s, &other, b"{\"remote\":1}\n");
    let before = head(s, &f.work);
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    let hanging = s.cli_with_program_dir_and_timeout(
        &hanging_git(s, "switched-git", HANGING_SWITCHED),
        std::time::Duration::from_secs(5),
    );

    assert_eq!(
        hanging.fast_forward(&f.work, &tip),
        Err(MemoryRepoError::PullInterrupted(Cause::CutOff))
    );
    assert_eq!(head(s, &f.work), before);
    assert_eq!(
        std::fs::read(f.work.join(".engram/manifest.json")).expect("manifest"),
        b"{\"base\":1}\n"
    );
    assert!(!f.work.join("added.txt").exists());
    assert_eq!(s.git(&f.work, &["status", "--porcelain"]), "");
}

/// A path the pull adds under a symlinked directory is refused up front,
/// so neither the pull nor its take-back ever writes or removes anything
/// through the link, outside the repository (review of 5d1a30c).
#[cfg(unix)]
#[test]
fn an_added_path_under_a_symlinked_directory_is_refused() {
    let f = Fixture::new("ff-symlinked-parent");
    let s = &f.sandbox;
    let other = f.other();
    write(&other, "linked/x.txt", b"theirs\n");
    publish_manifest(s, &other, b"{\"remote\":1}\n");
    let outside = s.path("outside");
    std::fs::create_dir_all(&outside).expect("outside dir");
    std::os::unix::fs::symlink(&outside, f.work.join("linked")).expect("symlink");
    let before = head(s, &f.work);
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    // Were the merge ever run and cut off, a writer would have left a file
    // at the link's target for the take-back to remove through the link.
    let writer = format!("printf 'theirs\\n' > '{}/x.txt'", outside.display());
    let hanging = s.cli_with_program_dir_and_timeout(
        &hanging_git(s, "outside-writer-git", &writer),
        std::time::Duration::from_secs(5),
    );
    assert_eq!(
        hanging.fast_forward(&f.work, &tip),
        Err(MemoryRepoError::LocalChanges)
    );
    assert_eq!(head(s, &f.work), before);
    assert!(
        std::fs::read_dir(&outside)
            .expect("outside")
            .next()
            .is_none(),
        "the merge never ran, and nothing outside the repository changed"
    );
}

/// A pull that replaces a clean tracked directory with a file advances: the
/// directory standing at the added path holds only tracked files the pull
/// deletes. An untracked file inside it is still in the way, and is kept
/// (Codex review of #308).
#[test]
fn a_clean_tracked_directory_the_pull_replaces_with_a_file_advances() {
    for untracked in [false, true] {
        let f = Fixture::new(&format!("ff-dir-to-file-{untracked}"));
        let s = &f.sandbox;
        write(&f.work, "notes/a.txt", b"old\n");
        s.git(&f.work, &["add", "notes/a.txt"]);
        s.git(&f.work, &["commit", "-q", "-m", "notes"]);
        s.git(&f.work, &["push", "-q", "origin", "main"]);
        let other = f.other();
        s.git(&other, &["rm", "-q", "-r", "notes"]);
        write(&other, "notes", b"a file now\n");
        s.git(&other, &["add", "notes"]);
        s.git(&other, &["commit", "-q", "-m", "notes as a file"]);
        s.git(&other, &["push", "-q", "origin", "main"]);
        if untracked {
            write(&f.work, "notes/mine.txt", b"mine\n");
        }
        let before = head(s, &f.work);
        let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
            panic!("fetched");
        };
        if untracked {
            assert_eq!(
                f.cli().fast_forward(&f.work, &tip),
                Err(MemoryRepoError::LocalChanges)
            );
            assert_eq!(head(s, &f.work), before);
            assert_eq!(
                std::fs::read(f.work.join("notes/mine.txt")).expect("kept"),
                b"mine\n"
            );
        } else {
            assert_eq!(
                f.cli().fast_forward(&f.work, &tip),
                Ok(FastForward::Advanced)
            );
            assert_eq!(head(s, &f.work), tip);
            assert_eq!(
                std::fs::read(f.work.join("notes")).expect("the file"),
                b"a file now\n"
            );
        }
    }
}

/// An empty directory at a path the pull adds is not in its way, as Git
/// accepts it (review of 44aafc6).
#[test]
fn an_empty_directory_at_a_path_the_pull_adds_is_not_in_the_way() {
    let f = Fixture::new("ff-empty-dir");
    let s = &f.sandbox;
    let other = f.other();
    write(&other, "notes", b"a file\n");
    publish_manifest(s, &other, b"{\"remote\":1}\n");
    std::fs::create_dir_all(f.work.join("notes")).expect("empty dir");
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    assert_eq!(
        f.cli().fast_forward(&f.work, &tip),
        Ok(FastForward::Advanced)
    );
    assert_eq!(
        std::fs::read(f.work.join("notes")).expect("the file"),
        b"a file\n"
    );
}

/// A pull that replaces a tracked directory with a file, cut off once the
/// file stands where the directory was, is taken back: the file goes and
/// the directory's tracked files come back (review of 44aafc6).
#[cfg(unix)]
#[test]
fn a_cut_off_directory_to_file_pull_is_taken_back() {
    let f = Fixture::new("ff-cut-off-dir");
    let s = &f.sandbox;
    write(&f.work, "notes/a.txt", b"old\n");
    s.git(&f.work, &["add", "notes/a.txt"]);
    s.git(&f.work, &["commit", "-q", "-m", "notes"]);
    s.git(&f.work, &["push", "-q", "origin", "main"]);
    let other = f.other();
    s.git(&other, &["rm", "-q", "-r", "notes"]);
    write(&other, "notes", b"a file now\n");
    s.git(&other, &["add", "notes"]);
    s.git(&other, &["commit", "-q", "-m", "notes as a file"]);
    s.git(&other, &["push", "-q", "origin", "main"]);
    let before = head(s, &f.work);
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    let replaced = "rm -r notes\n    printf 'a file now\\n' > notes\n    : > .git/index.lock";
    let hanging = s.cli_with_program_dir_and_timeout(
        &hanging_git(s, "dir-to-file-git", replaced),
        std::time::Duration::from_secs(5),
    );
    assert_eq!(
        hanging.fast_forward(&f.work, &tip),
        Err(MemoryRepoError::PullInterrupted(Cause::CutOff))
    );
    assert_eq!(head(s, &f.work), before);
    assert_eq!(
        std::fs::read(f.work.join("notes/a.txt")).expect("restored"),
        b"old\n"
    );
    assert_eq!(s.git(&f.work, &["status", "--porcelain"]), "");
}

/// A file already on disk at a path the pull adds is refused up front, as
/// Git would refuse it, so a file found there after a cut-off pull can only
/// be the merge's (#306).
#[test]
fn a_file_at_a_path_the_pull_adds_is_refused_up_front() {
    let f = Fixture::new("ff-added-exists");
    let s = &f.sandbox;
    let other = f.other();
    write(&other, "added.txt", b"theirs\n");
    publish_manifest(s, &other, b"{\"remote\":1}\n");
    write(&f.work, "added.txt", b"mine\n");
    let before = head(s, &f.work);
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    assert_eq!(
        f.cli().fast_forward(&f.work, &tip),
        Err(MemoryRepoError::LocalChanges)
    );
    assert_eq!(head(s, &f.work), before);
    assert_eq!(
        std::fs::read(f.work.join("added.txt")).expect("kept"),
        b"mine\n"
    );
}

/// Local changes the fast-forward would overwrite are refused and kept.
#[test]
fn local_changes_in_the_way_are_refused_and_kept() {
    let f = Fixture::new("ff-local-changes");
    let s = &f.sandbox;
    let other = f.other();
    publish_manifest(s, &other, b"{\"remote\":1}\n");
    write(&f.work, ".engram/manifest.json", b"{\"mine\":1}\n");
    let before = head(s, &f.work);
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    assert_eq!(
        f.cli().fast_forward(&f.work, &tip),
        Err(MemoryRepoError::LocalChanges)
    );
    assert_eq!(head(s, &f.work), before);
    assert_eq!(
        std::fs::read(f.work.join(".engram/manifest.json")).expect("manifest"),
        b"{\"mine\":1}\n",
        "the user's change is kept"
    );
}

/// A merge or rebase in progress is refused before anything moves, and no
/// repository filter runs on the checkout the fast-forward does.
#[test]
fn a_fast_forward_refuses_an_operation_and_runs_no_filter() {
    let f = Fixture::new("ff-guards");
    let s = &f.sandbox;
    let marker = s.path("smudge-marker");
    let other = f.other();
    write(&other, ".gitattributes", b".engram/** filter=spy\n");
    publish_manifest(s, &other, b"{\"remote\":1}\n");
    s.git(
        &f.work,
        &[
            "config",
            "filter.spy.smudge",
            &format!("sh -c 'echo ran >> {}; cat'", marker.display()),
        ],
    );
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    let before = head(s, &f.work);
    write(&f.work, ".git/MERGE_HEAD", format!("{before}\n").as_bytes());
    assert_eq!(
        f.cli().fast_forward(&f.work, &tip),
        Err(MemoryRepoError::OperationInProgress)
    );
    assert_eq!(head(s, &f.work), before);
    std::fs::remove_file(f.work.join(".git/MERGE_HEAD")).expect("merge state gone");
    assert_eq!(
        f.cli().fast_forward(&f.work, &tip),
        Ok(FastForward::Advanced)
    );
    assert!(!marker.exists(), "the smudge driver ran");
}

/// Only the fetched upstream head is fast-forwarded to: a commit that is
/// not the head of the tracking ref (a stale fetch, or a commit of the
/// user's own) is refused as `Busy` and nothing moves; Receive fetches
/// again.
#[test]
fn a_commit_that_is_not_the_fetched_upstream_head_is_refused() {
    let f = Fixture::new("ff-not-upstream");
    let s = &f.sandbox;
    let before = head(s, &f.work);
    s.git(&f.work, &["checkout", "-q", "-b", "side"]);
    write(&f.work, "side.txt", b"side\n");
    s.git(&f.work, &["add", "side.txt"]);
    s.git(&f.work, &["commit", "-q", "-m", "side"]);
    let side = head(s, &f.work);
    s.git(&f.work, &["checkout", "-q", "main"]);
    assert_eq!(
        f.cli().fast_forward(&f.work, &side),
        Err(MemoryRepoError::Busy)
    );
    assert_eq!(head(s, &f.work), before, "nothing moved");
}

/// The documented refusals before anything moves: a malformed commit id is
/// `Unreadable`; a detached `HEAD` or a branch without an upstream is
/// `NoUpstream`; an index lock held by another Git process is `Busy`.
#[test]
fn a_fast_forward_refuses_a_bad_id_no_upstream_or_a_held_lock() {
    let f = Fixture::new("ff-refusals");
    let s = &f.sandbox;
    let other = f.other();
    publish_manifest(s, &other, b"{\"remote\":1}\n");
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    let before = head(s, &f.work);
    assert_eq!(
        f.cli().fast_forward(&f.work, "not-a-commit"),
        Err(MemoryRepoError::Unreadable),
        "a malformed id"
    );

    write(&f.work, ".git/index.lock", b"");
    assert_eq!(
        f.cli().fast_forward(&f.work, &tip),
        Err(MemoryRepoError::Busy),
        "a held index lock"
    );
    std::fs::remove_file(f.work.join(".git/index.lock")).expect("lock released");
    assert_eq!(head(s, &f.work), before);

    s.git(&f.work, &["checkout", "-q", "--detach"]);
    assert_eq!(
        f.cli().fast_forward(&f.work, &tip),
        Err(MemoryRepoError::NoUpstream),
        "a detached HEAD"
    );
    s.git(&f.work, &["checkout", "-q", "main"]);
    s.git(&f.work, &["branch", "--unset-upstream"]);
    assert_eq!(
        f.cli().fast_forward(&f.work, &tip),
        Err(MemoryRepoError::NoUpstream),
        "a branch without an upstream"
    );
    assert_eq!(head(s, &f.work), before, "nothing moved");
}

/// A staged change the pull would overwrite is refused as local changes,
/// and neither `HEAD` nor the index moves (verifier probe, memory-receive).
#[test]
fn a_staged_change_in_the_way_is_refused_and_the_index_kept() {
    let f = Fixture::new("ff-staged");
    let s = &f.sandbox;
    let other = f.other();
    publish_manifest(s, &other, b"{\"remote\":1}\n");
    write(&f.work, ".engram/manifest.json", b"{\"mine\":1}\n");
    s.git(&f.work, &["add", ".engram/manifest.json"]);
    let before = head(s, &f.work);
    let index_before = s.git(&f.work, &["diff", "--cached", "--stat"]);
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    assert_eq!(
        f.cli().fast_forward(&f.work, &tip),
        Err(MemoryRepoError::LocalChanges)
    );
    assert_eq!(head(s, &f.work), before);
    assert_eq!(
        s.git(&f.work, &["diff", "--cached", "--stat"]),
        index_before
    );
}

/// A local change to a file the pull does not touch survives it (verifier
/// probe, memory-receive).
#[test]
fn an_unrelated_local_change_survives_a_fast_forward() {
    let f = Fixture::new("ff-unrelated-change");
    let s = &f.sandbox;
    let other = f.other();
    publish_manifest(s, &other, b"{\"remote\":1}\n");
    write(&f.work, "README.md", b"dirty\n");
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    assert_eq!(
        f.cli().fast_forward(&f.work, &tip),
        Ok(FastForward::Advanced)
    );
    assert_eq!(
        std::fs::read(f.work.join("README.md")).expect("README"),
        b"dirty\n"
    );
}

/// A remote deletion of a file edited locally is refused as local changes,
/// and the edit is kept (verifier probe, memory-receive).
#[test]
fn a_remote_deletion_of_a_locally_edited_file_is_refused() {
    let f = Fixture::new("ff-remote-delete");
    let s = &f.sandbox;
    let other = f.other();
    s.git(&other, &["rm", "-q", "README.md"]);
    s.git(&other, &["commit", "-q", "-m", "rm"]);
    s.git(&other, &["push", "-q", "origin", "main"]);
    write(&f.work, "README.md", b"mine\n");
    let before = head(s, &f.work);
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    assert_eq!(
        f.cli().fast_forward(&f.work, &tip),
        Err(MemoryRepoError::LocalChanges)
    );
    assert_eq!(head(s, &f.work), before);
    assert_eq!(
        std::fs::read(f.work.join("README.md")).expect("README"),
        b"mine\n"
    );
}

#[test]
fn a_fetch_follows_a_remote_whose_history_was_rewritten() {
    let f = Fixture::new("fetch-rewritten");
    let s = &f.sandbox;
    let other = f.other();
    write(&other, "x.txt", b"x\n");
    s.git(&other, &["add", "-A"]);
    s.git(&other, &["commit", "-q", "--amend", "-m", "rewritten"]);
    s.git(&other, &["push", "-q", "--force", "origin", "main"]);
    let tip = head(s, &other);

    assert_eq!(
        f.cli().fetch_upstream(&f.work),
        Ok(FetchOutcome::Fetched(tip))
    );
}

#[test]
fn an_unreachable_remote_is_offline() {
    let f = Fixture::new("offline");
    let missing = f.sandbox.path("does-not-exist.git");
    f.sandbox.git(
        &f.work,
        &["remote", "set-url", "origin", path_str(&missing)],
    );

    let fetch = f.cli().fetch_upstream(&f.work);
    assert_eq!(fetch, Err(MemoryRepoError::Offline));
    let text = fetch.expect_err("offline").to_string();
    assert!(!text.contains("does-not-exist"), "{text}");

    write(&f.work, ".engram/manifest.json", b"{}\n");
    f.cli().commit_engram(&f.work).expect("commit");
    assert_eq!(f.cli().push_current(&f.work), Err(MemoryRepoError::Offline));
}

#[test]
fn the_manifest_is_read_at_the_upstream_head() {
    let f = Fixture::new("manifest");
    let s = &f.sandbox;
    // The upstream head without a manifest.
    assert_eq!(
        f.cli().manifest_at_upstream(&f.work),
        Ok(UpstreamManifest::Absent)
    );
    // Another device publishes one; a local, different file is ignored.
    let other = f.other();
    publish_manifest(s, &other, b"{\"remote\":true}\n");
    write(&f.work, ".engram/manifest.json", b"{\"local\":true}\n");
    // Nothing fetched yet: the tracking ref still holds the old head.
    assert_eq!(
        f.cli().manifest_at_upstream(&f.work),
        Ok(UpstreamManifest::Absent)
    );
    f.cli().fetch_upstream(&f.work).expect("fetch");
    assert_eq!(
        f.cli().manifest_at_upstream(&f.work),
        Ok(UpstreamManifest::Present(b"{\"remote\":true}\n".to_vec()))
    );
}

/// A confirmed commit hands the staged manifest to the check, and commits
/// only when it accepts: refused, `.engram` is unstaged again and `HEAD`
/// does not move.
#[test]
fn a_confirmed_commit_records_only_a_manifest_the_check_accepts() {
    let f = Fixture::new("confirmed-commit");
    let before = head(&f.sandbox, &f.work);
    write(&f.work, ".engram/manifest.json", b"{\"seen\":true}\n");
    let seen = std::cell::RefCell::new(Vec::new());
    let refused = f.cli().commit_engram_confirmed(&f.work, &|staged| {
        seen.borrow_mut().push(staged.map(<[u8]>::to_vec));
        false
    });
    assert_eq!(refused, Err(MemoryRepoError::ManifestUnconfirmed));
    assert_eq!(*seen.borrow(), [Some(b"{\"seen\":true}\n".to_vec())]);
    assert_eq!(head(&f.sandbox, &f.work), before, "nothing committed");
    assert_eq!(
        staged_engram(&f.sandbox, &f.work),
        "",
        "nothing left staged"
    );

    let accepted = outcome(f.cli().commit_engram_confirmed(&f.work, &|staged| {
        staged == Some(b"{\"seen\":true}\n".as_slice())
    }));
    assert!(
        matches!(accepted, Ok(CommitOutcome::Committed(_))),
        "{accepted:?}"
    );
    assert_ne!(head(&f.sandbox, &f.work), before);
}

/// The commit records exactly the index the check saw: a write right after
/// the check (the verifier's probe against `git commit --only`) stays in
/// the working tree and never reaches the commit.
#[test]
fn a_write_after_the_check_never_reaches_the_commit() {
    let f = Fixture::new("confirmed-late-write");
    let confirmed: &[u8] = b"{\"confirmed\":1}\n";
    write(&f.work, ".engram/manifest.json", confirmed);
    let work = f.work.clone();
    let committed = outcome(f.cli().commit_engram_confirmed(&f.work, &|manifest| {
        let ok = manifest == Some(confirmed);
        write(&work, ".engram/manifest.json", b"{\"LATE\":2}\n");
        ok
    }));
    assert!(
        matches!(committed, Ok(CommitOutcome::Committed(_))),
        "{committed:?}"
    );
    assert_eq!(
        f.sandbox
            .git(&f.work, &["show", "HEAD:.engram/manifest.json"]),
        "{\"confirmed\":1}",
        "the commit holds what was checked"
    );
    assert_eq!(
        std::fs::read(f.work.join(".engram/manifest.json")).expect("manifest"),
        b"{\"LATE\":2}\n",
        "the late write is left in the working tree"
    );
}

/// With nothing new to commit, the check still decides: refused, nothing
/// moves and nothing is staged; accepted, nothing to commit. The check is
/// asked once, on the index `HEAD` plus `.engram` makes.
#[test]
fn a_confirmed_commit_with_nothing_new_is_still_checked() {
    let f = Fixture::new("confirmed-nothing-new");
    write(&f.work, ".engram/manifest.json", b"{\"held\":true}\n");
    assert!(matches!(
        f.cli().commit_engram(&f.work),
        Ok(CommitOutcome::Committed(_))
    ));
    let before = head(&f.sandbox, &f.work);
    let calls = std::cell::Cell::new(0);
    let refused = f.cli().commit_engram_confirmed(&f.work, &|_| {
        calls.set(calls.get() + 1);
        false
    });
    assert_eq!(refused, Err(MemoryRepoError::ManifestUnconfirmed));
    assert_eq!(calls.get(), 1);
    assert_eq!(head(&f.sandbox, &f.work), before);
    assert_eq!(staged_engram(&f.sandbox, &f.work), "");
    assert_eq!(
        outcome(f.cli().commit_engram_confirmed(&f.work, &|manifest| {
            manifest == Some(b"{\"held\":true}\n".as_slice())
        })),
        Ok(CommitOutcome::NothingToCommit)
    );
}

/// A refusal writes nothing: no commit anywhere on the branch, the user's
/// index as it was, and a commit someone else made meanwhile untouched.
#[test]
fn a_refusal_leaves_no_commit_and_another_commit_alone() {
    let f = Fixture::new("confirmed-refused-other");
    write(&f.work, ".engram/manifest.json", b"{\"mine\":1}\n");
    let work = f.work.clone();
    let sandbox = &f.sandbox;
    let refused = f.cli().commit_engram_confirmed(&f.work, &|_| {
        write(&work, "elsewhere.txt", b"someone else\n");
        sandbox.git(&work, &["add", "elsewhere.txt"]);
        sandbox.git(
            &work,
            &["commit", "-q", "-m", "someone else", "--", "elsewhere.txt"],
        );
        false
    });
    assert_eq!(refused, Err(MemoryRepoError::ManifestUnconfirmed));
    assert_eq!(
        f.sandbox.git(&f.work, &["log", "--format=%s"]),
        "someone else\ninitial",
        "no commit of Publish's on the branch"
    );
    assert_eq!(
        f.sandbox.git(&f.work, &["diff", "--cached", "--name-only"]),
        ""
    );
}

/// `HEAD` advances only by a compare and swap from the `HEAD` the commit was
/// built on: when someone else committed meanwhile, their commit stays,
/// Publish's is on no branch, nothing is left staged, and the error is
/// `Busy`, so nothing is pushed.
#[test]
fn a_head_that_moved_meanwhile_is_never_overwritten() {
    let f = Fixture::new("confirmed-head-moved");
    write(&f.work, ".engram/manifest.json", b"{\"mine\":1}\n");
    let work = f.work.clone();
    let sandbox = &f.sandbox;
    let raced = f.cli().commit_engram_confirmed(&f.work, &|_| {
        write(&work, "elsewhere.txt", b"someone else\n");
        sandbox.git(&work, &["add", "elsewhere.txt"]);
        sandbox.git(
            &work,
            &["commit", "-q", "-m", "someone else", "--", "elsewhere.txt"],
        );
        true
    });
    assert_eq!(raced, Err(MemoryRepoError::Busy));
    assert_eq!(
        f.sandbox.git(&f.work, &["log", "--format=%s"]),
        "someone else\ninitial"
    );
    assert_eq!(
        staged_engram(&f.sandbox, &f.work),
        "",
        "nothing left staged"
    );
}

/// The same compare and swap, against a commit landing right before
/// `update-ref` runs (a `git` wrapper makes it), the last moment another
/// process could slip in.
#[cfg(unix)]
#[test]
fn a_commit_landing_right_before_head_advances_is_never_dropped() {
    use std::os::unix::fs::PermissionsExt as _;
    let f = Fixture::new("confirmed-just-before");
    write(&f.work, ".engram/manifest.json", b"{\"mine\":1}\n");
    let wrapper_dir = f.sandbox.path("wrapper");
    std::fs::create_dir_all(&wrapper_dir).expect("wrapper dir");
    let flag = f.sandbox.path("committed-before");
    let wrapper = wrapper_dir.join("git");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\ncase \" $* \" in *\" update-ref \"*)\n  if [ ! -e '{flag}' ]; then\n    \
             : > '{flag}'\n    '{git}' commit -q --allow-empty -m 'someone else' || exit 1\n  \
             fi ;;\nesac\nexec '{git}' \"$@\"\n",
            git = f.sandbox.cli.program().display(),
            flag = flag.display(),
        ),
    )
    .expect("wrapper");
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).expect("mode");
    let cli = f.sandbox.cli_with_program_dir(&wrapper_dir);
    let raced = cli.commit_engram_confirmed(&f.work, &|_| true);
    assert!(flag.exists(), "the wrapper committed first");
    assert_eq!(raced, Err(MemoryRepoError::Busy));
    assert_eq!(
        f.sandbox.git(&f.work, &["log", "-1", "--format=%s"]),
        "someone else",
        "the other commit is never dropped"
    );
}

/// A `git` whose `update-ref` runs `snippet` (a shell fragment, with
/// `$GIT` the real Git) instead of the real call; every other call is the
/// real Git.
#[cfg(unix)]
fn with_update_ref(f: &Fixture, label: &str, snippet: &str) -> omnifrons_adapters::GitCli {
    use std::os::unix::fs::PermissionsExt as _;
    let wrapper_dir = f.sandbox.path(label);
    std::fs::create_dir_all(&wrapper_dir).expect("wrapper dir");
    let wrapper = wrapper_dir.join("git");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nGIT='{git}'\ncase \" $* \" in *\" update-ref \"*)\n{snippet}\n;;\nesac\n\
             exec \"$GIT\" \"$@\"\n",
            git = f.sandbox.cli.program().display(),
        ),
    )
    .expect("wrapper");
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).expect("mode");
    f.sandbox.cli_with_program_dir(&wrapper_dir)
}

/// An `update-ref` that moved `HEAD` but then reported a failure: the
/// commit landed, so the result is the commit, with the index matching it.
#[cfg(unix)]
#[test]
fn an_advance_that_landed_despite_a_failure_is_the_commit() {
    let f = Fixture::new("advance-landed");
    write(&f.work, ".engram/manifest.json", b"{\"mine\":1}\n");
    let cli = with_update_ref(&f, "landed", "\"$GIT\" \"$@\"; exit 1");
    let landed = outcome(cli.commit_engram_confirmed(&f.work, &|_| true));
    let Ok(CommitOutcome::Committed(id)) = landed else {
        panic!("the commit landed: {landed:?}");
    };
    assert_eq!(head(&f.sandbox, &f.work), id);
    assert_eq!(staged_engram(&f.sandbox, &f.work), "");
}

/// An `update-ref` refused on a ref lock, with `HEAD` unmoved: `Busy`, and
/// the user's index goes back to `HEAD`. Any other refusal keeps its own
/// class rather than reading as `Busy`.
#[cfg(unix)]
#[test]
fn a_refused_advance_restores_the_index_and_keeps_its_class() {
    let cases = [
        (
            "echo \"fatal: cannot lock ref 'HEAD': Unable to create 'HEAD.lock': File exists.\" >&2; exit 128",
            MemoryRepoError::Busy,
        ),
        (
            "echo 'fatal: something else' >&2; exit 128",
            MemoryRepoError::Unreadable,
        ),
    ];
    for (index, (snippet, expected)) in cases.into_iter().enumerate() {
        let f = Fixture::new("advance-refused");
        write(&f.work, ".engram/manifest.json", b"{\"mine\":1}\n");
        let before = head(&f.sandbox, &f.work);
        let cli = with_update_ref(&f, &format!("refused-{index}"), snippet);
        assert_eq!(
            cli.commit_engram_confirmed(&f.work, &|_| true),
            Err(expected)
        );
        assert_eq!(head(&f.sandbox, &f.work), before, "{snippet}");
        assert_eq!(staged_engram(&f.sandbox, &f.work), "", "{snippet}");
    }
}

/// The user checks out another branch at the same commit right before the
/// advance: the compare and swap is on the branch the commit was built for,
/// named, so the commit never lands on the other branch. The result is
/// `Busy`, since a push now would carry the other branch.
#[cfg(unix)]
#[test]
fn a_branch_switch_during_the_advance_never_carries_the_commit_over() {
    let f = Fixture::new("advance-switch");
    write(&f.work, ".engram/manifest.json", b"{\"mine\":1}\n");
    let before = head(&f.sandbox, &f.work);
    let cli = with_update_ref(
        &f,
        "switch",
        "\"$GIT\" checkout -q -b other || exit 1\nexec \"$GIT\" \"$@\"",
    );
    assert_eq!(
        cli.commit_engram_confirmed(&f.work, &|_| true),
        Err(MemoryRepoError::Busy)
    );
    assert_eq!(
        f.sandbox.git(&f.work, &["rev-parse", "other"]),
        before,
        "the other branch is untouched"
    );
    assert_eq!(
        f.sandbox
            .git(&f.work, &["log", "-1", "--format=%s", "main"]),
        "sync engram memories",
        "the commit is on the branch it was built for"
    );
    assert_eq!(
        staged_engram(&f.sandbox, &f.work),
        "",
        "nothing left staged"
    );
}

/// The same branch switch when `update-ref` wrote and then reported a
/// failure: a commit that landed is still `Busy` while another branch is
/// checked out, as when the call succeeded.
#[cfg(unix)]
#[test]
fn a_branch_switch_with_a_landed_but_failed_advance_is_busy() {
    let f = Fixture::new("advance-switch-landed");
    write(&f.work, ".engram/manifest.json", b"{\"mine\":1}\n");
    let cli = with_update_ref(
        &f,
        "switch-landed",
        "\"$GIT\" checkout -q -b other || exit 1\n\"$GIT\" \"$@\"; exit 1",
    );
    assert_eq!(
        cli.commit_engram_confirmed(&f.work, &|_| true),
        Err(MemoryRepoError::Busy)
    );
    assert_eq!(
        f.sandbox
            .git(&f.work, &["log", "-1", "--format=%s", "main"]),
        "sync engram memories"
    );
    assert_eq!(staged_engram(&f.sandbox, &f.work), "");
}

/// The confirmed commit is what a push must carry: the new commit when one
/// was made, the tip the check ran on when nothing was new. `push_confirmed`
/// pushes exactly it, even with another commit on the branch, and refuses
/// a value that is not an object name.
#[test]
fn the_confirmed_commit_is_the_one_pushed() {
    let f = Fixture::new("confirmed-push");
    write(&f.work, ".engram/manifest.json", b"{\"one\":1}\n");
    let made = f
        .cli()
        .commit_engram_confirmed(&f.work, &|_| true)
        .expect("committed");
    let CommitOutcome::Committed(id) = &made.outcome else {
        panic!("a commit: {made:?}");
    };
    assert_eq!(made.commit.as_deref(), Some(id.as_str()));
    let tip = head(&f.sandbox, &f.work);
    let nothing = f
        .cli()
        .commit_engram_confirmed(&f.work, &|_| true)
        .expect("nothing new");
    assert_eq!(nothing.outcome, CommitOutcome::NothingToCommit);
    assert_eq!(nothing.commit.as_deref(), Some(tip.as_str()));
    // Another commit on the branch stays local.
    write(&f.work, "elsewhere.txt", b"later\n");
    f.sandbox.git(&f.work, &["add", "elsewhere.txt"]);
    f.sandbox.git(&f.work, &["commit", "-q", "-m", "later"]);
    assert_eq!(
        f.cli().push_confirmed(&f.work, &tip, &nothing.target),
        Ok(PushOutcome::Pushed)
    );
    assert_eq!(f.sandbox.git(&f.bare, &["rev-parse", "main"]), tip);
    assert_eq!(
        f.cli()
            .push_confirmed(&f.work, "not-an-object", &nothing.target),
        Err(MemoryRepoError::Unreadable)
    );
    let elsewhere = PushTarget {
        remote: "origin".to_owned(),
        remote_ref: "main".to_owned(),
    };
    assert_eq!(
        f.cli().push_confirmed(&f.work, &tip, &elsewhere),
        Err(MemoryRepoError::Unreadable),
        "a ref outside refs/"
    );
    assert_eq!(
        made.target,
        PushTarget {
            remote: "origin".to_owned(),
            remote_ref: "refs/heads/main".to_owned(),
        }
    );
}

/// A merge started by another process while the commit is being built is
/// caught before the user's index is touched: the operation check runs
/// again right before it, and nothing is committed.
#[test]
fn an_operation_started_during_the_build_is_caught_before_the_index_changes() {
    let f = Fixture::new("confirmed-merge-started");
    write(&f.work, ".engram/manifest.json", b"{\"mine\":1}\n");
    let before = head(&f.sandbox, &f.work);
    let work = f.work.clone();
    let started = f.cli().commit_engram_confirmed(&f.work, &|_| {
        write(&work, ".git/MERGE_HEAD", format!("{before}\n").as_bytes());
        true
    });
    assert_eq!(started, Err(MemoryRepoError::OperationInProgress));
    assert_eq!(head(&f.sandbox, &f.work), before);
    assert_eq!(staged_engram(&f.sandbox, &f.work), "");
}

/// With no `.engram` at all there is nothing to stage: the check still
/// decides, with no manifest, whether that is what it confirmed.
#[test]
fn a_confirmed_commit_with_no_engram_folder_asks_the_check_too() {
    let f = Fixture::new("confirmed-no-engram");
    assert_eq!(
        f.cli()
            .commit_engram_confirmed(&f.work, &|staged| staged.is_some()),
        Err(MemoryRepoError::ManifestUnconfirmed)
    );
    assert_eq!(
        outcome(
            f.cli()
                .commit_engram_confirmed(&f.work, &|staged| staged.is_none())
        ),
        Ok(CommitOutcome::NothingToCommit)
    );
}

/// A staged manifest that is not a regular file keeps its own error (a
/// retry does not clear it), never the check's refusal, and nothing is
/// committed or left staged.
#[cfg(unix)]
#[test]
fn a_staged_manifest_that_is_a_symlink_is_unreadable_and_nothing_is_committed() {
    let f = Fixture::new("confirmed-symlink");
    let before = head(&f.sandbox, &f.work);
    write(&f.work, ".engram/real.json", b"{}\n");
    std::os::unix::fs::symlink("real.json", f.work.join(".engram").join("manifest.json"))
        .expect("symlink");
    assert_eq!(
        f.cli().commit_engram_confirmed(&f.work, &|_| true),
        Err(MemoryRepoError::Unreadable)
    );
    assert_eq!(head(&f.sandbox, &f.work), before, "nothing committed");
    assert_eq!(
        staged_engram(&f.sandbox, &f.work),
        "",
        "nothing left staged"
    );
}

#[test]
fn a_manifest_over_the_bound_is_refused_and_one_at_the_bound_is_read() {
    let f = Fixture::new("manifest-bound");
    let s = &f.sandbox;
    let other = f.other();
    let limit = usize::try_from(MANIFEST_LIMIT_BYTES).expect("limit");
    publish_manifest(s, &other, &vec![b' '; limit]);
    f.cli().fetch_upstream(&f.work).expect("fetch");
    let at_bound = f.cli().manifest_at_upstream(&f.work);
    assert!(
        matches!(&at_bound, Ok(UpstreamManifest::Present(bytes)) if bytes.len() == limit),
        "at the bound: {:?}",
        at_bound.map(|_| ())
    );

    publish_manifest(s, &other, &vec![b' '; limit + 1]);
    f.cli().fetch_upstream(&f.work).expect("fetch");
    assert_eq!(
        f.cli().manifest_at_upstream(&f.work),
        Err(MemoryRepoError::ManifestTooLarge)
    );
}

#[test]
fn every_remote_is_listed_with_its_urls_after_insteadof() {
    let f = Fixture::new("remotes");
    let s = &f.sandbox;
    let repo = &f.work;
    s.git(
        repo,
        &[
            "remote",
            "set-url",
            "origin",
            "https://example.invalid/team/memory.git",
        ],
    );
    s.git(
        repo,
        &[
            "remote",
            "add",
            "backup",
            "ssh://git@example.invalid/backup.git",
        ],
    );
    s.git(
        repo,
        &[
            "remote",
            "set-url",
            "--push",
            "backup",
            "https://u:hunter2@example.invalid/push.git",
        ],
    );
    s.git(
        repo,
        &[
            "config",
            "url.https://mirror.invalid/.insteadOf",
            "https://example.invalid/",
        ],
    );

    let mut remotes = f.cli().remotes(repo).expect("remotes");
    remotes.sort_by(|a, b| a.name.cmp(&b.name));

    let names: Vec<&str> = remotes.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, ["backup", "origin"]);
    let urls = |urls: &[omnifrons_app::memory_repo::RemoteUrl]| -> Vec<String> {
        urls.iter().map(|u| u.as_str().to_owned()).collect()
    };
    let [backup, origin] = remotes.as_slice() else {
        panic!("two remotes");
    };
    assert_eq!(
        urls(&origin.fetch),
        ["https://mirror.invalid/team/memory.git"]
    );
    assert_eq!(
        urls(&origin.push),
        ["https://mirror.invalid/team/memory.git"]
    );
    assert_eq!(
        urls(&backup.fetch),
        ["ssh://git@example.invalid/backup.git"]
    );
    assert_eq!(
        urls(&backup.push),
        ["https://u:hunter2@example.invalid/push.git"]
    );
    let shown = format!("{:?} {}", backup.push, backup.push[0].redacted());
    assert!(!shown.contains("hunter2"), "{shown}");
}

#[test]
fn a_relative_remote_is_named_by_the_repository_that_owns_it() {
    let f = Fixture::new("remotes-relative");
    // `work` and `remote.git` are siblings, so `../remote.git` is the bare
    // repository from `work`, whatever this process's working directory is.
    f.sandbox
        .git(&f.work, &["remote", "set-url", "origin", "../remote.git"]);
    let remotes = f.cli().remotes(&f.work).expect("remotes");
    let [origin] = remotes.as_slice() else {
        panic!("one remote");
    };
    assert_eq!(origin.fetch[0].as_str(), "../remote.git");
    let absolute = omnifrons_app::memory_repo::remote_identity(path_str(&f.bare));
    assert_eq!(origin.fetch[0].identity(), absolute);
    assert_eq!(origin.push[0].identity(), absolute);
}

#[test]
fn a_relative_remote_read_from_a_subdirectory_is_named_as_git_resolves_it() {
    let f = Fixture::new("remotes-relative-subdirectory");
    // Git resolves a relative remote against the worktree's top level, not
    // the directory it is run from: `../remote.git` from `work/sub/deeper`
    // is still the bare repository beside `work`.
    f.sandbox
        .git(&f.work, &["remote", "set-url", "origin", "../remote.git"]);
    let deeper = f.work.join("sub").join("deeper");
    std::fs::create_dir_all(&deeper).expect("subdirectory");
    f.sandbox.git(&deeper, &["ls-remote", "-q", "origin"]);
    let remotes = f.cli().remotes(&deeper).expect("remotes");
    let [origin] = remotes.as_slice() else {
        panic!("one remote");
    };
    let absolute = omnifrons_app::memory_repo::remote_identity(path_str(&f.bare));
    assert_eq!(origin.fetch[0].identity(), absolute);
    assert_eq!(origin.push[0].identity(), absolute);
}

#[test]
fn a_relative_remote_outside_a_worktree_is_named_from_the_folder_git_runs_in() {
    let f = Fixture::new("remotes-relative-bare");
    // Outside a worktree Git does not move: from `remote.git/refs` the
    // remote `../mirror.git` is `remote.git/mirror.git`, not a sibling of
    // the bare repository.
    let mirror = f.bare.join("mirror.git");
    std::fs::create_dir_all(&mirror).expect("mirror folder");
    f.sandbox
        .git(&f.bare, &["remote", "add", "mirror", "../mirror.git"]);
    let refs = f.bare.join("refs");
    let remotes = f.cli().remotes(&refs).expect("remotes");
    let [named] = remotes.as_slice() else {
        panic!("one remote");
    };
    assert_eq!(
        named.fetch[0].identity(),
        omnifrons_app::memory_repo::remote_identity(path_str(&mirror))
    );
}

#[test]
fn a_folder_inside_the_git_directory_lists_its_remotes_from_that_folder() {
    let f = Fixture::new("remotes-relative-git-dir");
    // Inside `.git` there is no worktree to move to either: Git resolves
    // `../remote.git` from `work/.git`, which names `work/remote.git`.
    f.sandbox
        .git(&f.work, &["remote", "set-url", "origin", "../remote.git"]);
    let git_dir = f.work.join(".git");
    let beside = f.work.join("remote.git");
    std::fs::create_dir_all(&beside).expect("folder beside .git");
    let remotes = f.cli().remotes(&git_dir).expect("remotes");
    let [origin] = remotes.as_slice() else {
        panic!("one remote");
    };
    assert_eq!(
        origin.fetch[0].identity(),
        omnifrons_app::memory_repo::remote_identity(path_str(&beside))
    );
}

/// Outside a worktree the folder itself is the base, so it is taken
/// canonically: reached through a symlink, `../mirror.git` still names the
/// folder beside the real one.
#[cfg(unix)]
#[test]
fn a_folder_outside_a_worktree_reached_through_a_symlink_resolves_from_its_real_place() {
    let f = Fixture::new("remotes-relative-symlink");
    let mirror = f.bare.join("mirror.git");
    std::fs::create_dir_all(&mirror).expect("mirror folder");
    f.sandbox
        .git(&f.bare, &["remote", "add", "mirror", "../mirror.git"]);
    let elsewhere = f.sandbox.path("elsewhere");
    std::fs::create_dir_all(&elsewhere).expect("elsewhere");
    let link = elsewhere.join("refs-link");
    std::os::unix::fs::symlink(f.bare.join("refs"), &link).expect("symlink");
    let remotes = f.cli().remotes(&link).expect("remotes");
    let [named] = remotes.as_slice() else {
        panic!("one remote");
    };
    assert_eq!(
        named.fetch[0].identity(),
        omnifrons_app::memory_repo::remote_identity(path_str(&mirror))
    );
}

#[test]
fn a_repository_without_remotes_lists_none() {
    let sandbox = Sandbox::new("remotes-none");
    let repo = sandbox.init_repo("work", &[("README.md", b"memory\n")]);
    assert_eq!(sandbox.cli.remotes(&repo), Ok(Vec::new()));
}

#[test]
fn a_folder_that_is_not_a_repository_has_no_remotes_to_read() {
    let sandbox = Sandbox::new("remotes-not-a-repository");
    let folder = sandbox.path("plain");
    std::fs::create_dir_all(&folder).expect("folder");
    assert_eq!(
        sandbox.cli.remotes(&folder),
        Err(MemoryRepoError::NotARepository)
    );
}

#[test]
fn a_repository_whose_config_cannot_be_read_is_not_mistaken_for_a_plain_folder() {
    let sandbox = Sandbox::new("remotes-bad-config");
    let repo = sandbox.init_repo("work", &[("README.md", b"memory\n")]);
    std::fs::write(repo.join(".git").join("config"), "[remote \"origin\"\n").expect("config");
    assert_eq!(sandbox.cli.remotes(&repo), Err(MemoryRepoError::Unreadable));
}

/// The names of `repo`'s staged changes under `.engram`.
fn staged_engram(sandbox: &Sandbox, repo: &Path) -> String {
    sandbox.git(repo, &["diff", "--cached", "--name-only", "--", ".engram"])
}

#[test]
fn a_commit_that_fails_after_the_add_leaves_engram_unstaged() {
    let f = Fixture::new("commit-rollback");
    let s = &f.sandbox;
    write(&f.work, ".engram/manifest.json", b"{}\n");
    write(&f.work, "staged.txt", b"s\n");
    s.git(&f.work, &["add", "staged.txt"]);
    // A merge in progress refuses a partial commit, after the add ran.
    let before = head(s, &f.work);
    write(&f.work, ".git/MERGE_HEAD", format!("{before}\n").as_bytes());

    let result = f.cli().commit_engram(&f.work);

    assert_eq!(result, Err(MemoryRepoError::OperationInProgress));
    assert_eq!(head(s, &f.work), before);
    assert_eq!(staged_engram(s, &f.work), "", "no half-done commit");
    assert_eq!(
        s.git(&f.work, &["diff", "--cached", "--name-only"]),
        "staged.txt",
        "the user's own staged file is left alone"
    );
    assert!(f.work.join(".engram/manifest.json").exists());
}

/// Every operation `git commit` refuses to interleave with is refused the
/// same way, before anything is written: a rebase, cherry-pick or revert
/// in progress, and a conflicted index.
#[test]
fn an_operation_in_progress_is_refused_before_anything_is_written() {
    for state in [
        "rebase-merge",
        "rebase-apply",
        "CHERRY_PICK_HEAD",
        "REVERT_HEAD",
    ] {
        let f = Fixture::new("commit-in-progress");
        let s = &f.sandbox;
        write(&f.work, ".engram/manifest.json", b"{}\n");
        let before = head(s, &f.work);
        let marker = f.work.join(".git").join(state);
        if state.starts_with("rebase") {
            std::fs::create_dir_all(&marker).expect("rebase state");
        } else {
            write(
                &f.work,
                &format!(".git/{state}"),
                format!("{before}\n").as_bytes(),
            );
        }
        assert_eq!(
            f.cli().commit_engram(&f.work),
            Err(MemoryRepoError::OperationInProgress),
            "{state}"
        );
        assert_eq!(head(s, &f.work), before, "{state}");
        assert_eq!(staged_engram(s, &f.work), "", "{state}");
    }
    // A conflicted index: an entry at stage 1 for some path.
    let f = Fixture::new("commit-conflicted");
    let s = &f.sandbox;
    write(&f.work, ".engram/manifest.json", b"{}\n");
    let before = head(s, &f.work);
    let blob = s.git(&f.work, &["rev-parse", "HEAD:README.md"]);
    s.git(&f.work, &["rm", "-q", "--cached", "README.md"]);
    let mut child = std::process::Command::new(s.cli.program())
        .current_dir(&f.work)
        .args(["update-index", "--index-info"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .expect("update-index");
    std::io::Write::write_all(
        child.stdin.as_mut().expect("stdin"),
        format!("100644 {blob} 1\tREADME.md\n").as_bytes(),
    )
    .expect("index info");
    drop(child.stdin.take());
    assert!(child.wait().expect("update-index").success());
    assert_ne!(
        s.git(&f.work, &["ls-files", "--unmerged"]),
        "",
        "a conflict"
    );
    assert_eq!(
        f.cli().commit_engram(&f.work),
        Err(MemoryRepoError::OperationInProgress)
    );
    assert_eq!(head(s, &f.work), before);
}

#[test]
fn an_ignored_engram_folder_has_its_own_error_and_stages_nothing() {
    let f = Fixture::new("commit-ignored");
    let s = &f.sandbox;
    write(&f.work, ".gitignore", b".engram/\n");
    write(&f.work, ".engram/manifest.json", b"{}\n");
    let before = head(s, &f.work);
    assert_eq!(
        f.cli().commit_engram(&f.work),
        Err(MemoryRepoError::EngramIgnored)
    );
    // Also through the info/exclude file.
    write(&f.work, ".gitignore", b"");
    write(&f.work, ".git/info/exclude", b"/.engram\n");
    assert_eq!(
        f.cli().commit_engram(&f.work),
        Err(MemoryRepoError::EngramIgnored)
    );
    assert_eq!(head(s, &f.work), before);
    assert_eq!(s.git(&f.work, &["diff", "--cached", "--name-only"]), "");
    let text = MemoryRepoError::EngramIgnored.to_string();
    assert!(!text.contains('/'), "{text}");
}

/// #315: an ignore rule that matches a chunk the manifest lists, but not
/// the manifest, must not let Publish report a commit that lacks the chunk.
#[test]
fn an_ignored_chunk_under_engram_is_refused_and_nothing_is_committed() {
    let f = Fixture::new("commit-ignored-chunk");
    let s = &f.sandbox;
    write(&f.work, ".gitignore", b"*.gz\n");
    write(&f.work, ".engram/manifest.json", b"{}\n");
    write(&f.work, ".engram/chunks/a.jsonl.gz", b"chunk");
    write(&f.work, ".engram/chunks/b.jsonl", b"kept");
    let before = head(s, &f.work);
    let index_before = s.git(&f.work, &["ls-files", "--stage"]);

    assert_eq!(
        f.cli().commit_engram(&f.work),
        Err(MemoryRepoError::EngramIgnored)
    );

    assert_eq!(head(s, &f.work), before, "no commit landed");
    assert_eq!(
        s.git(&f.work, &["ls-files", "--stage"]),
        index_before,
        "the user's index is untouched"
    );
    assert_eq!(s.git(&f.work, &["diff", "--cached", "--name-only"]), "");
    // The same through the confirmed path Publish uses.
    assert_eq!(
        outcome(f.cli().commit_engram_confirmed(&f.work, &|_| true)),
        Err(MemoryRepoError::EngramIgnored)
    );
    assert_eq!(head(s, &f.work), before);
}

/// #315, narrowed: a file a repository deliberately ignores under `.engram/`
/// outside `chunks/` (a scratch or lock file) never refuses a publish and is
/// never committed.
#[test]
fn an_ignored_scratch_file_under_engram_outside_the_chunks_still_publishes() {
    let f = Fixture::new("commit-ignored-scratch");
    let s = &f.sandbox;
    write(&f.work, ".gitignore", b"*.tmp\n");
    write(&f.work, ".engram/manifest.json", b"{}\n");
    write(&f.work, ".engram/chunks/a.jsonl.gz", b"chunk");
    write(&f.work, ".engram/scratch.tmp", b"scratch");

    let outcome = f.cli().commit_engram(&f.work).expect("commit");

    assert!(
        matches!(outcome, CommitOutcome::Committed(_)),
        "{outcome:?}"
    );
    let tree = s.git(
        &f.work,
        &["ls-tree", "-r", "--name-only", "HEAD", ".engram"],
    );
    let mut paths: Vec<&str> = tree.lines().collect();
    paths.sort_unstable();
    assert_eq!(
        paths,
        [".engram/chunks/a.jsonl.gz", ".engram/manifest.json"]
    );
    assert!(f.work.join(".engram/scratch.tmp").exists());
}

/// #315: a file tracked under `.engram/` that a later ignore rule matches is
/// still staged as before: the check refuses only untracked ignored files.
#[test]
fn a_tracked_file_under_engram_that_a_rule_now_ignores_is_still_committed() {
    let f = Fixture::new("commit-tracked-ignored");
    let s = &f.sandbox;
    publish_manifest(s, &f.work, b"{\"v\":1}\n");
    write(&f.work, ".engram/chunks/a.jsonl.gz", b"one");
    s.git(&f.work, &["add", "-f", ".engram/chunks/a.jsonl.gz"]);
    s.git(&f.work, &["commit", "-q", "-m", "chunk"]);
    s.git(&f.work, &["push", "-q", "origin", "main"]);
    write(&f.work, ".gitignore", b"*.gz\n");
    write(&f.work, ".engram/chunks/a.jsonl.gz", b"two");

    let outcome = f.cli().commit_engram(&f.work).expect("commit");

    assert!(
        matches!(outcome, CommitOutcome::Committed(_)),
        "{outcome:?}"
    );
    let shown = s.git(&f.work, &["show", "HEAD:.engram/chunks/a.jsonl.gz"]);
    assert_eq!(shown, "two");
}

/// #315, existing behaviour: with no ignore rule every file under
/// `.engram/` is in the commit, and an ignored manifest is still refused.
#[test]
fn every_file_under_engram_is_committed_when_none_is_ignored() {
    let f = Fixture::new("commit-all-engram");
    let s = &f.sandbox;
    write(&f.work, ".engram/manifest.json", b"{}\n");
    write(&f.work, ".engram/chunks/a.jsonl.gz", b"chunk");
    write(&f.work, ".engram/chunks/deeper/b.jsonl.gz", b"chunk");
    write(&f.work, ".engram/notes.txt", b"n");

    let outcome = f.cli().commit_engram(&f.work).expect("commit");

    assert!(
        matches!(outcome, CommitOutcome::Committed(_)),
        "{outcome:?}"
    );
    let tree = s.git(
        &f.work,
        &["ls-tree", "-r", "--name-only", "HEAD", ".engram"],
    );
    let mut paths: Vec<&str> = tree.lines().collect();
    paths.sort_unstable();
    assert_eq!(
        paths,
        [
            ".engram/chunks/a.jsonl.gz",
            ".engram/chunks/deeper/b.jsonl.gz",
            ".engram/manifest.json",
            ".engram/notes.txt",
        ]
    );
    // An ignored manifest alone is still refused.
    write(&f.work, ".engram/manifest.json", b"{\"v\":2}\n");
    write(&f.work, ".gitignore", b"manifest.json\n");
    s.git(&f.work, &["rm", "-q", "--cached", ".engram/manifest.json"]);
    s.git(&f.work, &["commit", "-q", "-m", "untrack"]);
    assert_eq!(
        f.cli().commit_engram(&f.work),
        Err(MemoryRepoError::EngramIgnored)
    );
}

#[test]
fn a_held_index_lock_is_busy_and_nothing_is_committed() {
    let f = Fixture::new("commit-busy");
    let s = &f.sandbox;
    write(&f.work, ".engram/manifest.json", b"{}\n");
    write(&f.work, ".git/index.lock", b"");
    let before = head(s, &f.work);

    let result = f.cli().commit_engram(&f.work);

    assert_eq!(result, Err(MemoryRepoError::Busy));
    assert_eq!(head(s, &f.work), before);
    assert!(
        f.work.join(".git/index.lock").exists(),
        "another process's lock stays"
    );
    std::fs::remove_file(f.work.join(".git/index.lock")).expect("unlock");
    assert_eq!(staged_engram(s, &f.work), "");
}

#[cfg(unix)]
#[test]
fn a_repository_clean_filter_never_runs_on_commit() {
    let f = Fixture::new("commit-filter");
    let s = &f.sandbox;
    let marker = s.path("marker");
    write(&f.work, ".gitattributes", b".engram/** filter=spy\n");
    s.git(&f.work, &["add", ".gitattributes"]);
    s.git(&f.work, &["commit", "-q", "-m", "attributes"]);
    s.git(&f.work, &["push", "-q", "origin", "main"]);
    s.git(
        &f.work,
        &[
            "config",
            "filter.spy.clean",
            &format!("sh -c 'echo ran >> {}; cat'", marker.display()),
        ],
    );
    write(&f.work, ".engram/manifest.json", b"{}\n");

    let outcome = f.cli().commit_engram(&f.work).expect("commit");

    assert!(matches!(outcome, CommitOutcome::Committed(_)));
    assert!(!marker.exists(), "the clean driver ran");
    let blob = s.git(&f.work, &["show", "HEAD:.engram/manifest.json"]);
    assert_eq!(blob, "{}");
}

#[test]
fn a_commit_that_could_never_be_pushed_is_refused_before_staging() {
    let f = Fixture::new("commit-no-upstream");
    let s = &f.sandbox;
    write(&f.work, ".engram/manifest.json", b"{}\n");
    let before = head(s, &f.work);
    // Detached HEAD.
    s.git(&f.work, &["checkout", "-q", "--detach"]);
    assert_eq!(
        f.cli().commit_engram(&f.work),
        Err(MemoryRepoError::NoUpstream)
    );
    assert_eq!(staged_engram(s, &f.work), "");
    // A branch without an upstream.
    s.git(&f.work, &["checkout", "-q", "-b", "lonely"]);
    assert_eq!(
        f.cli().commit_engram(&f.work),
        Err(MemoryRepoError::NoUpstream)
    );
    assert_eq!(staged_engram(s, &f.work), "");
    assert_eq!(head(s, &f.work), before);
}

#[test]
fn a_deleted_remote_branch_leaves_no_stale_manifest() {
    let f = Fixture::new("fetch-gone");
    let s = &f.sandbox;
    publish_manifest(s, &f.work, b"{\"chunks\":[]}\n");
    assert_eq!(
        f.cli()
            .fetch_upstream(&f.work)
            .map(|o| matches!(o, FetchOutcome::Fetched(_))),
        Ok(true)
    );
    assert!(matches!(
        f.cli().manifest_at_upstream(&f.work),
        Ok(UpstreamManifest::Present(_))
    ));
    // The remote branch goes away (HEAD of the bare remote moves first).
    s.git(&f.bare, &["symbolic-ref", "HEAD", "refs/heads/elsewhere"]);
    s.git(&f.bare, &["branch", "-D", "main"]);

    assert_eq!(
        f.cli().fetch_upstream(&f.work),
        Ok(FetchOutcome::NoUpstream)
    );
    assert_eq!(
        f.cli().manifest_at_upstream(&f.work),
        Ok(UpstreamManifest::NoUpstream)
    );
}

#[test]
fn a_gone_remote_branch_is_no_upstream_even_if_its_tracking_ref_cannot_be_dropped() {
    let f = Fixture::new("fetch-gone-locked");
    let s = &f.sandbox;
    publish_manifest(s, &f.work, b"{\"chunks\":[]}\n");
    assert!(matches!(
        f.cli().fetch_upstream(&f.work),
        Ok(FetchOutcome::Fetched(_))
    ));
    s.git(&f.bare, &["symbolic-ref", "HEAD", "refs/heads/elsewhere"]);
    s.git(&f.bare, &["branch", "-D", "main"]);
    // Another git process holds the tracking ref's lock, so dropping the
    // ref fails; the branch is still gone, and that is what the fetch says.
    let lock = f.work.join(".git/refs/remotes/origin/main.lock");
    std::fs::create_dir_all(lock.parent().expect("refs dir")).expect("refs dir");
    std::fs::write(&lock, b"").expect("a held ref lock");

    assert_eq!(
        f.cli().fetch_upstream(&f.work),
        Ok(FetchOutcome::NoUpstream)
    );
}

#[test]
fn a_push_refused_for_another_reason_is_rejected() {
    let f = Fixture::new("push-rejected");
    let s = &f.sandbox;
    // A non-bare remote with `main` checked out refuses a push to it.
    let remote = s.path("checked-out");
    let parent = s.path("");
    s.git(&parent, &["clone", "-q", path_str(&f.bare), "checked-out"]);
    s.git(&f.work, &["remote", "set-url", "origin", path_str(&remote)]);
    write(&f.work, "more.txt", b"m\n");
    s.git(&f.work, &["add", "more.txt"]);
    s.git(&f.work, &["commit", "-q", "-m", "more"]);

    assert_eq!(
        f.cli().push_current(&f.work),
        Err(MemoryRepoError::Rejected)
    );
}

#[cfg(unix)]
#[test]
fn a_symlink_manifest_at_the_upstream_is_refused() {
    let f = Fixture::new("manifest-symlink");
    let s = &f.sandbox;
    std::fs::create_dir_all(f.work.join(".engram")).expect("dir");
    std::os::unix::fs::symlink("/etc/hostname", f.work.join(".engram/manifest.json"))
        .expect("symlink");
    s.git(&f.work, &["add", "-A"]);
    s.git(&f.work, &["commit", "-q", "-m", "link"]);
    s.git(&f.work, &["push", "-q", "origin", "main"]);
    assert!(matches!(
        f.cli().fetch_upstream(&f.work),
        Ok(FetchOutcome::Fetched(_))
    ));

    assert_eq!(
        f.cli().manifest_at_upstream(&f.work),
        Err(MemoryRepoError::Unreadable)
    );
}

/// The take-back's causes (#326): a typed, path-free reason kept for every
/// `PullInterrupted`. The merge is a wrapper that writes part of the pull
/// and fails, and `other_cases` makes one later step fail, hang or answer
/// as a lock.
#[cfg(unix)]
fn interrupted_by(
    label: &str,
    merge_body: &str,
    other_cases: &str,
    timeout: std::time::Duration,
) -> MemoryRepoError {
    let (f, before, tip) = pull_adding_a_file(label);
    let s = &f.sandbox;
    let wrapper = failing_merge_git(s, "cause-git", merge_body, 1, other_cases);
    let cli = s.cli_with_program_dir_and_timeout(&wrapper, timeout);
    let answer = cli.fast_forward(&f.work, &tip);
    assert_eq!(head(s, &f.work), before, "the branch did not move");
    answer.expect_err("the pull did not finish")
}

#[cfg(unix)]
const MERGE_FAILS: &str = "echo 'error: unable to write' >&2";

#[cfg(unix)]
const GIT_LOCK_MESSAGE: &str =
    "echo \"fatal: Unable to create '$PWD/.git/index.lock': File exists.\" >&2";

/// The two-tree switch ran and failed for a reason other than a lock.
#[cfg(unix)]
#[test]
fn a_failed_take_back_switch_is_kept_as_its_cause() {
    let error = interrupted_by(
        "cause-switch-failed",
        MERGE_FAILS,
        "  *\" read-tree \"*)\n    echo 'fatal: unable to switch' >&2\n    exit 128 ;;\n",
        std::time::Duration::from_secs(30),
    );
    assert_eq!(error, MemoryRepoError::PullInterrupted(Cause::SwitchFailed));
}

/// The switch met a lock another Git process holds, after a merge that
/// failed for another reason.
#[cfg(unix)]
#[test]
fn a_take_back_switch_that_meets_a_lock_is_kept_as_its_cause() {
    let error = interrupted_by(
        "cause-switch-lock",
        MERGE_FAILS,
        &format!("  *\" read-tree \"*)\n    {GIT_LOCK_MESSAGE}\n    exit 128 ;;\n"),
        std::time::Duration::from_secs(30),
    );
    assert_eq!(
        error,
        MemoryRepoError::PullInterrupted(Cause::TakeBackLockHeld)
    );
}

/// A switch that cannot run (here, one that runs past its deadline) is its
/// own cause, after either kind of failed merge.
#[cfg(unix)]
#[test]
fn a_take_back_switch_that_cannot_run_is_kept_as_its_cause() {
    let hang = "  *\" read-tree \"*)\n    exec sleep 60 ;;\n";
    for (label, merge_body) in [
        ("cause-not-run", MERGE_FAILS),
        ("cause-not-run-lock", GIT_LOCK_MESSAGE),
    ] {
        let error = interrupted_by(label, merge_body, hang, std::time::Duration::from_secs(5));
        assert_eq!(
            error,
            MemoryRepoError::PullInterrupted(Cause::SwitchNotRun),
            "{label}"
        );
    }
}

/// The added files cannot be listed, so none is compared or removed.
#[cfg(unix)]
#[test]
fn a_take_back_that_cannot_list_the_added_files_is_kept_as_its_cause() {
    let error = interrupted_by(
        "cause-not-comparable",
        "printf 'theirs\\n' > added.txt\n    echo 'error: unable to write' >&2",
        "  *\" diff \"*\"--no-abbrev\"*)\n    exit 1 ;;\n",
        std::time::Duration::from_secs(30),
    );
    assert_eq!(
        error,
        MemoryRepoError::PullInterrupted(Cause::AddedPathsNotComparable)
    );
}

/// A file the merge wrote that the take-back may remove, in a directory
/// that became read-only: it stays, and the cause says it could not go.
#[cfg(unix)]
#[test]
fn an_added_file_that_cannot_be_removed_is_kept_as_its_cause() {
    use std::os::unix::fs::PermissionsExt as _;

    let f = Fixture::new("cause-not-removed");
    let s = &f.sandbox;
    write(&f.work, "z/keep.txt", b"keep\n");
    s.git(&f.work, &["add", "-A"]);
    s.git(&f.work, &["commit", "-q", "-m", "tracked"]);
    s.git(&f.work, &["push", "-q", "origin", "main"]);
    let other = f.other();
    write(&other, "z/added.txt", b"theirs\n");
    s.git(&other, &["add", "-A"]);
    s.git(&other, &["commit", "-q", "-m", "remote"]);
    s.git(&other, &["push", "-q", "origin", "main"]);
    let before = head(s, &f.work);
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    // A directory permission does not stop root: the failure cannot be made.
    let Some(probe) = ReadOnlyDir::new(f.work.join("z")) else {
        return;
    };
    drop(probe);
    let wrapper = failing_merge_git(
        s,
        "read-only-git",
        "printf 'theirs\\n' > z/added.txt\n    chmod 555 z\n    echo 'error: unable to write' >&2",
        1,
        "",
    );
    let cli = s.cli_with_program_dir(&wrapper);

    let answer = cli.fast_forward(&f.work, &tip);
    std::fs::set_permissions(f.work.join("z"), std::fs::Permissions::from_mode(0o755))
        .expect("writable again");

    assert_eq!(
        answer,
        Err(MemoryRepoError::PullInterrupted(Cause::AddedFileNotRemoved))
    );
    assert_eq!(head(s, &f.work), before);
    assert!(f.work.join("z/added.txt").exists(), "the file stays");
}

/// A cut-off merge whose killed lock cannot be removed (here a directory
/// stands where the lock file would) leaves it, and says so.
#[cfg(unix)]
#[test]
fn a_cut_off_lock_that_cannot_be_removed_is_kept_as_its_cause() {
    let (f, before, tip) = pull_adding_a_file("cause-stale-lock");
    let s = &f.sandbox;
    let hanging = s.cli_with_program_dir_and_timeout(
        &hanging_git(
            s,
            "stale-lock-git",
            "mkdir .git/index.lock\n    : > .git/index.lock/held",
        ),
        std::time::Duration::from_secs(5),
    );

    assert_eq!(
        hanging.fast_forward(&f.work, &tip),
        Err(MemoryRepoError::PullInterrupted(Cause::StaleLockKept))
    );
    assert_eq!(head(s, &f.work), before);
}

/// A cut-off merge after which the branch head cannot be read.
#[cfg(unix)]
#[test]
fn a_cut_off_whose_head_cannot_be_read_is_kept_as_its_cause() {
    let (f, _before, tip) = pull_adding_a_file("cause-head-unreadable");
    let s = &f.sandbox;
    let hanging = s.cli_with_program_dir_and_timeout(
        &hanging_git(s, "head-git", "printf 'garbage\\n' > .git/HEAD"),
        std::time::Duration::from_secs(5),
    );

    assert_eq!(
        hanging.fast_forward(&f.work, &tip),
        Err(MemoryRepoError::PullInterrupted(Cause::HeadUnreadable))
    );
}

/// A cut-off merge after which the branch is neither at `head` nor at the
/// pulled commit: nothing is taken back.
#[cfg(unix)]
#[test]
fn a_cut_off_that_leaves_the_branch_elsewhere_is_kept_as_its_cause() {
    let (f, before, tip) = pull_adding_a_file("cause-branch-moved");
    let s = &f.sandbox;
    let hanging = s.cli_with_program_dir_and_timeout(
        &hanging_git(s, "moved-git", "\"$REAL\" update-ref HEAD HEAD~1"),
        std::time::Duration::from_secs(5),
    );

    assert_eq!(
        hanging.fast_forward(&f.work, &tip),
        Err(MemoryRepoError::PullInterrupted(Cause::BranchMoved))
    );
    assert_ne!(head(s, &f.work), before, "the branch was moved elsewhere");
}

/// docs/roaming-and-engram-sync.md: a pulled symbolic link at an added path
/// is left in place, never removed, and the answer is `PullInterrupted`.
#[cfg(unix)]
#[test]
fn a_pulled_symlink_at_an_added_path_is_left_in_place() {
    let f = Fixture::new("ff-added-symlink");
    let s = &f.sandbox;
    publish_manifest(s, &f.work, b"{\"base\":1}\n");
    let other = f.other();
    std::os::unix::fs::symlink("elsewhere", other.join("added.txt")).expect("symlink");
    publish_manifest(s, &other, b"{\"remote\":1}\n");
    let before = head(s, &f.work);
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    let wrapper = failing_merge_git(
        s,
        "symlink-git",
        "ln -s elsewhere added.txt\n    echo 'error: unable to write' >&2",
        1,
        "",
    );
    let cli = s.cli_with_program_dir(&wrapper);

    assert_eq!(
        cli.fast_forward(&f.work, &tip),
        Err(MemoryRepoError::PullInterrupted(Cause::AddedPathNotAFile))
    );

    assert_eq!(head(s, &f.work), before);
    assert_eq!(
        std::fs::read_link(f.work.join("added.txt")).expect("the link stays"),
        Path::new("elsewhere")
    );
}

/// A fixture whose upstream adds `.gitattributes` (`attributes`) and
/// `added.txt` (`theirs`), fetched.
#[cfg(unix)]
fn pull_adding_attributes(label: &str, attributes: &[u8]) -> (Fixture, String, String) {
    let f = Fixture::new(label);
    let s = &f.sandbox;
    let other = f.other();
    write(&other, ".gitattributes", attributes);
    write(&other, "added.txt", b"theirs\n");
    s.git(&other, &["add", "-A"]);
    s.git(&other, &["commit", "-q", "-m", "attributes"]);
    s.git(&other, &["push", "-q", "origin", "main"]);
    let before = head(s, &f.work);
    let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
        panic!("fetched");
    };
    (f, before, tip)
}

/// A pull that adds a `.gitattributes` which changes how an added file is
/// checked out (`eol=crlf`). The take-back hashes with the attributes of
/// the tree as it stands. When the merge failed before it wrote the
/// attributes, a CRLF file does not hash to the pulled blob: it stays and
/// the answer is conservative. When both were written, both are removed.
/// Nothing else is touched either way.
#[cfg(unix)]
#[test]
fn a_pull_adding_attributes_is_taken_back_conservatively() {
    let attributes = b"added.txt text eol=crlf\n";
    let crlf = "printf 'theirs\\r\\n' > added.txt";

    let (f, before, tip) = pull_adding_attributes("ff-attrs-missing", attributes);
    let s = &f.sandbox;
    write(&f.work, "unrelated.txt", b"mine\n");
    let wrapper = failing_merge_git(
        s,
        "attrs-missing-git",
        &format!("{crlf}\n    echo 'error: unable to write' >&2"),
        1,
        "",
    );
    assert_eq!(
        s.cli_with_program_dir(&wrapper).fast_forward(&f.work, &tip),
        Err(MemoryRepoError::PullInterrupted(Cause::ContentMismatch)),
        "the attributes the take-back sees differ from the merge's"
    );
    assert_eq!(head(s, &f.work), before);
    assert_eq!(
        std::fs::read(f.work.join("added.txt")).expect("the file stays"),
        b"theirs\r\n"
    );
    assert_eq!(
        std::fs::read(f.work.join("unrelated.txt")).expect("untouched"),
        b"mine\n"
    );

    let (f, before, tip) = pull_adding_attributes("ff-attrs-written", attributes);
    let s = &f.sandbox;
    write(&f.work, "unrelated.txt", b"mine\n");
    let wrapper = failing_merge_git(
        s,
        "attrs-written-git",
        &format!(
            "printf 'added.txt text eol=crlf\\n' > .gitattributes\n    {crlf}\n    \
             echo 'error: unable to write' >&2"
        ),
        1,
        "",
    );
    assert_eq!(
        s.cli_with_program_dir(&wrapper).fast_forward(&f.work, &tip),
        Err(MemoryRepoError::PullFailed),
        "both files are the merge's own"
    );
    assert_eq!(head(s, &f.work), before);
    assert!(!f.work.join(".gitattributes").exists());
    assert!(!f.work.join("added.txt").exists());
    assert_eq!(
        std::fs::read(f.work.join("unrelated.txt")).expect("untouched"),
        b"mine\n"
    );
}

/// A filter driver marked `required` in the repository config never runs
/// during the take-back (the neutralizers switch it and its `required`
/// off), and the take-back still removes what the merge wrote.
#[cfg(unix)]
#[test]
fn a_required_filter_driver_never_runs_in_the_take_back() {
    let (f, before, tip) = pull_adding_attributes("ff-required-filter", b"added.txt filter=mtg\n");
    let s = &f.sandbox;
    let marker = s.path("mtg-filter-marker");
    for (key, value) in [
        (
            "filter.mtg.clean",
            format!("sh -c 'echo ran >> {}; cat'", marker.display()),
        ),
        (
            "filter.mtg.smudge",
            format!("sh -c 'echo ran >> {}; cat'", marker.display()),
        ),
        ("filter.mtg.required", "true".to_owned()),
    ] {
        s.git(&f.work, &["config", key, &value]);
    }
    let wrapper = failing_merge_git(
        s,
        "required-filter-git",
        "printf 'added.txt filter=mtg\\n' > .gitattributes\n    printf 'theirs\\n' > added.txt\n    \
         echo 'error: unable to write' >&2",
        1,
        "",
    );

    assert_eq!(
        s.cli_with_program_dir(&wrapper).fast_forward(&f.work, &tip),
        Err(MemoryRepoError::PullFailed)
    );

    assert!(!marker.exists(), "the required filter driver ran");
    assert_eq!(head(s, &f.work), before);
    assert!(!f.work.join(".gitattributes").exists());
    assert!(!f.work.join("added.txt").exists());
}

/// Several added paths stay at once: a removal that failed outranks a file
/// with other content, whichever path comes first.
#[cfg(unix)]
#[test]
fn the_cause_of_several_staying_files_does_not_depend_on_path_order() {
    use std::os::unix::fs::PermissionsExt as _;

    for (label, dir) in [("ro-first", "a"), ("ro-last", "z")] {
        let f = Fixture::new(&format!("cause-order-{label}"));
        let s = &f.sandbox;
        write(&f.work, &format!("{dir}/keep.txt"), b"keep\n");
        s.git(&f.work, &["add", "-A"]);
        s.git(&f.work, &["commit", "-q", "-m", "tracked"]);
        s.git(&f.work, &["push", "-q", "origin", "main"]);
        let other = f.other();
        write(&other, &format!("{dir}/added.txt"), b"theirs\n");
        write(&other, "m.txt", b"theirs\n");
        s.git(&other, &["add", "-A"]);
        s.git(&other, &["commit", "-q", "-m", "remote"]);
        s.git(&other, &["push", "-q", "origin", "main"]);
        let before = head(s, &f.work);
        let Ok(FetchOutcome::Fetched(tip)) = f.cli().fetch_upstream(&f.work) else {
            panic!("fetched");
        };
        // A directory permission does not stop root: the failure cannot be made.
        let Some(probe) = ReadOnlyDir::new(f.work.join(dir)) else {
            return;
        };
        drop(probe);
        let wrapper = failing_merge_git(
            s,
            "order-git",
            &format!(
                "printf 'theirs\\n' > {dir}/added.txt\n    printf 'someone else\\n' > m.txt\n    \
                 chmod 555 {dir}\n    echo 'error: unable to write' >&2"
            ),
            1,
            "",
        );

        let answer = s.cli_with_program_dir(&wrapper).fast_forward(&f.work, &tip);
        std::fs::set_permissions(f.work.join(dir), std::fs::Permissions::from_mode(0o755))
            .expect("writable again");

        assert_eq!(
            answer,
            Err(MemoryRepoError::PullInterrupted(Cause::AddedFileNotRemoved)),
            "{label}"
        );
        assert_eq!(head(s, &f.work), before, "{label}");
        assert!(
            f.work.join("m.txt").exists(),
            "{label}: the other file stays"
        );
    }
}
