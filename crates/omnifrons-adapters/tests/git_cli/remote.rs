//! S5, S7, S8, S4: the exact refspec is pushed without force, the exact ref
//! is fetched, a remote ref is deleted only under a lease, a worktree is
//! added without touching the source checkout, and a submodule pointer's
//! reachability is checked against its own remote.

use std::path::{Path, PathBuf};

use omnifrons_adapters::git_cli::{
    DeleteOutcome, FetchOutcome, GitError, GitPath, ObjectId, PushOutcome, Rejection, RemoteRef,
    SubmoduleReachability,
};

use crate::support::{Sandbox, index_bytes, write};
use crate::tree::{build, include};

const REF: &str = "refs/omnifrons/handoffs/agent-1/h1";

/// A repository with a bare `origin` and two handoff commits on `main`'s
/// `HEAD`: `first` and an unrelated `second`.
fn publisher(sandbox: &Sandbox) -> (PathBuf, PathBuf, ObjectId, ObjectId) {
    let bare = sandbox.init_bare("remote.git");
    let repo = sandbox.init_repo("repo", &[("a.txt", b"a\n")]);
    sandbox.git(&repo, &["remote", "add", "origin", bare.to_str().unwrap()]);
    let head = sandbox.oid(&repo, "HEAD");
    write(&repo, "a.txt", b"first\n");
    let tree = build(sandbox, &repo, &[include("a.txt")]).tree;
    let first = sandbox
        .cli
        .create_commit(&repo, &tree, &head, "first")
        .expect("first")
        .commit;
    write(&repo, "a.txt", b"second\n");
    let tree = build(sandbox, &repo, &[include("a.txt")]).tree;
    let second = sandbox
        .cli
        .create_commit(&repo, &tree, &head, "second")
        .expect("second")
        .commit;
    (repo, bare, first, second)
}

fn remote_refs(sandbox: &Sandbox, repo: &Path) -> Vec<RemoteRef> {
    sandbox
        .cli
        .list_remote_refs(repo, "origin", &["refs/omnifrons/handoffs/*"])
        .expect("ls-remote")
}

/// A ref at another commit refuses the create-only push (the lease
/// expects no ref at all), and nothing is forced.
#[test]
fn a_push_without_force_is_refused_over_a_ref_at_another_commit() {
    let sandbox = Sandbox::new("push");
    let (repo, _bare, first, second) = publisher(&sandbox);
    let push = |commit: &ObjectId| {
        sandbox
            .cli
            .push_commit(&repo, "origin", commit, REF)
            .expect("push")
    };

    assert_eq!(push(&first), PushOutcome::Created);
    assert_eq!(push(&first), PushOutcome::UpToDate);
    assert_eq!(push(&second), PushOutcome::Rejected(Rejection::StaleLease));
    assert_eq!(
        remote_refs(&sandbox, &repo),
        [RemoteRef {
            name: REF.to_owned(),
            oid: first.clone()
        }]
    );
    // Nothing but the exact refspec went: no branch, no tag.
    sandbox.git(&repo, &["tag", "-a", "-m", "t", "v1"]);
    let all = sandbox
        .cli
        .list_remote_refs(&repo, "origin", &[])
        .expect("ls-remote");
    assert_eq!(all.len(), 1, "{all:?}");
}

/// The push only creates: a managed ref that already exists on the
/// remote, even at an ancestor of the commit (a plain push would
/// fast-forward it), is refused and left where it is.
#[test]
fn a_push_never_moves_a_ref_that_already_exists_even_at_an_ancestor() {
    let sandbox = Sandbox::new("push-create-only");
    let (repo, _bare, first, _second) = publisher(&sandbox);
    let head = sandbox.oid(&repo, "HEAD");
    assert_eq!(
        sandbox
            .cli
            .push_commit(&repo, "origin", &head, REF)
            .expect("push the base"),
        PushOutcome::Created
    );

    let outcome = sandbox
        .cli
        .push_commit(&repo, "origin", &first, REF)
        .expect("push over the base");

    assert_eq!(outcome, PushOutcome::Rejected(Rejection::StaleLease));
    assert_eq!(
        remote_refs(&sandbox, &repo),
        [RemoteRef {
            name: REF.to_owned(),
            oid: head
        }]
    );
}

/// Objects from a remote are checked as they arrive (`fsckObjects`): a
/// commit Git's own checks refuse (an unparseable author date) fails the
/// fetch, and the local ref is not created.
#[test]
fn a_fetched_object_that_fails_its_checks_is_refused() {
    let sandbox = Sandbox::new("fetch-fsck");
    let source = sandbox.init_repo("source", &[("a.txt", b"a\n")]);
    let tree = sandbox.git(&source, &["rev-parse", "HEAD^{tree}"]);
    let raw = sandbox.path("bad-commit");
    std::fs::write(
        &raw,
        format!(
            "tree {tree}\nauthor A <a@example.invalid> notadate +0000\n\
             committer A <a@example.invalid> 1700000000 +0000\n\nbad\n"
        ),
    )
    .expect("raw commit");
    let bad = sandbox.git(
        &source,
        &[
            "hash-object",
            "-t",
            "commit",
            "--literally",
            "-w",
            raw.to_str().unwrap(),
        ],
    );
    sandbox.git(&source, &["update-ref", REF, bad.as_str()]);
    let receiver = sandbox.init_repo("receiver", &[("r.txt", b"r\n")]);
    let local = "refs/omnifrons/received/agent-1/h1";

    let fetched = sandbox
        .cli
        .fetch_ref(&receiver, source.to_str().unwrap(), REF, local);

    assert!(fetched.is_err(), "{fetched:?}");
    assert!(
        sandbox
            .try_git(&receiver, &["rev-parse", "--verify", "--quiet", local])
            .stdout
            .is_empty(),
        "the local ref was created"
    );
}

#[test]
fn the_exact_ref_is_fetched_and_nothing_else() {
    let sandbox = Sandbox::new("fetch");
    let (repo, bare, first, second) = publisher(&sandbox);
    sandbox
        .cli
        .push_commit(&repo, "origin", &first, REF)
        .expect("push first");
    let other = "refs/omnifrons/handoffs/agent-1/h2";
    sandbox
        .cli
        .push_commit(&repo, "origin", &second, other)
        .expect("push second");
    sandbox.git(&repo, &["push", "-q", "origin", "main"]);

    let receiver = sandbox.init_repo("receiver", &[("r.txt", b"r\n")]);
    sandbox.git(
        &receiver,
        &["remote", "add", "origin", bare.to_str().unwrap()],
    );
    let local = "refs/omnifrons/received/agent-1/h1";
    assert_eq!(
        sandbox
            .cli
            .fetch_ref(&receiver, "origin", REF, local)
            .expect("fetch"),
        FetchOutcome::Fetched(first.clone())
    );
    assert_eq!(sandbox.oid(&receiver, local), first);
    let refs = sandbox.git(&receiver, &["for-each-ref", "--format=%(refname)"]);
    assert_eq!(
        refs,
        format!("refs/heads/main\n{local}"),
        "more than the exact ref arrived"
    );
    assert!(
        !receiver.join(".git/FETCH_HEAD").exists(),
        "FETCH_HEAD was written"
    );

    assert_eq!(
        sandbox
            .cli
            .fetch_ref(
                &receiver,
                "origin",
                "refs/omnifrons/handoffs/agent-1/none",
                "refs/omnifrons/received/none"
            )
            .expect("fetch missing"),
        FetchOutcome::NotFound
    );
    assert_eq!(
        sandbox
            .cli
            .fetch_ref(&receiver, "origin", other, local)
            .expect("fetch over"),
        FetchOutcome::Rejected(Rejection::NonFastForward)
    );
    assert_eq!(
        sandbox.oid(&receiver, local),
        first,
        "the local ref was overwritten"
    );
}

#[test]
fn a_remote_ref_is_deleted_only_under_its_lease() {
    let sandbox = Sandbox::new("delete");
    let (repo, _bare, first, second) = publisher(&sandbox);
    sandbox
        .cli
        .push_commit(&repo, "origin", &first, REF)
        .expect("push");
    assert_eq!(
        sandbox
            .cli
            .delete_remote_ref(&repo, "origin", REF, &second)
            .expect("stale delete"),
        DeleteOutcome::Rejected(Rejection::StaleLease)
    );
    assert_eq!(remote_refs(&sandbox, &repo).len(), 1);
    assert_eq!(
        sandbox
            .cli
            .delete_remote_ref(&repo, "origin", REF, &first)
            .expect("delete"),
        DeleteOutcome::Deleted
    );
    assert!(remote_refs(&sandbox, &repo).is_empty());
    assert_eq!(
        sandbox
            .cli
            .delete_remote_ref(&repo, "origin", REF, &first)
            .expect("delete again"),
        DeleteOutcome::Rejected(Rejection::StaleLease)
    );
}

/// `push.gpgSign=true` makes a plain `git push` demand a signed push the
/// remote does not offer; neither the publish nor the guarded delete asks
/// for one.
#[test]
fn a_configured_push_signature_never_blocks_the_publish_or_the_delete() {
    let sandbox = Sandbox::new("delete-signed");
    let (repo, _bare, first, _second) = publisher(&sandbox);
    sandbox.git(&repo, &["config", "push.gpgSign", "true"]);
    assert_eq!(
        sandbox
            .cli
            .push_commit(&repo, "origin", &first, REF)
            .expect("push"),
        PushOutcome::Created
    );
    assert_eq!(
        sandbox
            .cli
            .delete_remote_ref(&repo, "origin", REF, &first)
            .expect("delete"),
        DeleteOutcome::Deleted
    );
    assert!(remote_refs(&sandbox, &repo).is_empty());
}

/// Make `urls` the push URLs of `repo`'s `origin`, in that order, in
/// place of any it had: `git push origin` goes to each of them.
fn push_urls(sandbox: &Sandbox, repo: &Path, urls: &[&Path]) {
    let _ = sandbox.try_git(repo, &["config", "--unset-all", "remote.origin.pushurl"]);
    for url in urls {
        sandbox.git(
            repo,
            &[
                "config",
                "--add",
                "remote.origin.pushurl",
                url.to_str().unwrap(),
            ],
        );
    }
}

/// The commit the bare repository `bare` holds at `name`, if any.
fn ref_in(sandbox: &Sandbox, bare: &Path, name: &str) -> Option<ObjectId> {
    let oid = sandbox.git(bare, &["for-each-ref", "--format=%(objectname)", name]);
    (!oid.is_empty()).then(|| ObjectId::parse(&oid).expect("oid"))
}

/// `git push <remote>` goes to every push URL and reports each one apart:
/// a create the second URL refuses is a rejection though the first took
/// it, a second URL Git cannot reach is an error, and only a push every
/// URL takes is a success (finding I).
#[test]
fn a_push_succeeds_only_when_every_push_url_takes_it() {
    let sandbox = Sandbox::new("push-urls");
    let (repo, bare, first, second) = publisher(&sandbox);
    let other = sandbox.init_bare("other.git");
    push_urls(&sandbox, &repo, &[&bare, &other]);
    // The second URL already holds the ref, at another commit.
    sandbox.git(
        &repo,
        &[
            "push",
            "-q",
            other.to_str().unwrap(),
            &format!("{second}:{REF}"),
        ],
    );
    let push = |name: &str| sandbox.cli.push_commit(&repo, "origin", &first, name);
    assert_eq!(
        push(REF).expect("push"),
        PushOutcome::Rejected(Rejection::StaleLease)
    );
    assert_eq!(ref_in(&sandbox, &bare, REF), Some(first.clone()));
    assert_eq!(ref_in(&sandbox, &other, REF), Some(second.clone()));
    // Retried: the first URL is up to date, the second still refuses.
    assert_eq!(
        push(REF).expect("retry"),
        PushOutcome::Rejected(Rejection::StaleLease)
    );
    assert_eq!(ref_in(&sandbox, &other, REF), Some(second));

    // Git stops at a URL it cannot reach, and reports no status for it.
    let unreachable = "refs/omnifrons/handoffs/agent-1/h2";
    push_urls(&sandbox, &repo, &[&bare, &sandbox.path("missing.git")]);
    let result = push(unreachable);
    assert!(
        matches!(result, Err(GitError::RemoteUnavailable { .. })),
        "{result:?}"
    );
    assert_eq!(ref_in(&sandbox, &bare, unreachable), Some(first.clone()));

    // Every URL takes it: created, then up to date.
    let taken = "refs/omnifrons/handoffs/agent-1/h3";
    push_urls(&sandbox, &repo, &[&bare, &other]);
    assert_eq!(push(taken).expect("push"), PushOutcome::Created);
    assert_eq!(push(taken).expect("retry"), PushOutcome::UpToDate);
    assert_eq!(ref_in(&sandbox, &bare, taken), Some(first.clone()));
    assert_eq!(ref_in(&sandbox, &other, taken), Some(first));
}

#[test]
fn a_detached_worktree_leaves_the_source_checkout_untouched() {
    let sandbox = Sandbox::new("worktree");
    let (repo, _bare, first, _second) = publisher(&sandbox);
    write(&repo, "a.txt", b"uncommitted work\n");
    sandbox.git(&repo, &["add", "a.txt"]);
    write(&repo, "a.txt", b"more uncommitted work\n");
    let head = sandbox.oid(&repo, "HEAD");
    let index = index_bytes(&repo);
    let status = sandbox.git(&repo, &["status", "--porcelain=v2"]);

    let target = sandbox.path("claimed");
    sandbox
        .cli
        .add_detached_worktree(&repo, &target, &first)
        .expect("worktree add");

    assert_eq!(std::fs::read(target.join("a.txt")).unwrap(), b"first\n");
    assert_eq!(sandbox.oid(&target, "HEAD"), first);
    assert!(
        !sandbox
            .try_git(&target, &["symbolic-ref", "-q", "HEAD"])
            .status
            .success(),
        "not detached"
    );
    assert_eq!(sandbox.oid(&repo, "HEAD"), head);
    assert_eq!(
        sandbox.git(&repo, &["symbolic-ref", "HEAD"]),
        "refs/heads/main"
    );
    assert_eq!(index_bytes(&repo), index);
    assert_eq!(
        std::fs::read(repo.join("a.txt")).unwrap(),
        b"more uncommitted work\n"
    );
    assert_eq!(sandbox.git(&repo, &["status", "--porcelain=v2"]), status);

    let relative = sandbox
        .cli
        .add_detached_worktree(&repo, Path::new("relative"), &first);
    assert!(relative.is_err(), "a relative worktree path was accepted");
}

#[test]
fn a_submodule_pointer_is_checked_against_its_own_remote() {
    let sandbox = Sandbox::new("reach");
    let source = sandbox.init_repo("subsource", &[("lib.txt", b"v1\n")]);
    let v1 = sandbox.oid(&source, "HEAD");
    write(&source, "lib.txt", b"v2\n");
    let v2 = sandbox.commit_all(&source, "v2");
    let repo = sandbox.init_repo("repo", &[("a.txt", b"a\n")]);
    sandbox.git(
        &repo,
        &["submodule", "add", "-q", source.to_str().unwrap(), "sub"],
    );
    sandbox.commit_all(&repo, "add submodule");
    let sub = GitPath::from("sub");
    let reach = |pointer: &ObjectId| {
        sandbox
            .cli
            .submodule_reachability(&repo, &sub, pointer)
            .expect("reach")
    };

    assert_eq!(reach(&v2), SubmoduleReachability::AdvertisedTip);
    assert_eq!(reach(&v1), SubmoduleReachability::AncestorOfAdvertisedTip);
    let sub_repo = repo.join("sub");
    write(&sub_repo, "lib.txt", b"local only\n");
    let local = sandbox.commit_all(&sub_repo, "never pushed");
    assert_eq!(reach(&local), SubmoduleReachability::Unproven);
    let missing = ObjectId::parse(&"1".repeat(40)).unwrap();
    assert_eq!(reach(&missing), SubmoduleReachability::Unproven);

    // A submodule that is not checked out proves nothing, and the
    // superproject's own remote is never asked in its place.
    sandbox.git(&repo, &["submodule", "deinit", "-q", "-f", "sub"]);
    assert_eq!(reach(&v2), SubmoduleReachability::Unproven);
}

#[cfg(unix)]
mod unix {
    use std::path::Path;

    use omnifrons_adapters::git_cli::{
        CandidateRequest, DeleteOutcome, FetchOutcome, GitError, GitPath, PushOutcome, Rejection,
    };

    use super::{REF, publisher, push_urls, ref_in};
    use crate::exec::unix::script;
    use crate::support::{Sandbox, backdate, write};
    use crate::tree::{build, include};

    const HOOKS: [&str; 12] = [
        "reference-transaction",
        "post-index-change",
        "post-checkout",
        "pre-push",
        "pre-commit",
        "post-commit",
        "commit-msg",
        "prepare-commit-msg",
        "pre-auto-gc",
        "post-rewrite",
        "post-merge",
        "fsmonitor-watchman",
    ];

    /// Every handoff operation the adapter offers, once, on `repo`.
    fn every_operation(sandbox: &Sandbox, repo: &Path, worktree: &Path) {
        let cli = &sandbox.cli;
        cli.status(repo).expect("status");
        cli.repository_facts(repo).expect("facts");
        cli.classify_config(repo, "origin").expect("config");
        write(repo, "a.txt", b"hooked\n");
        let candidate = build(sandbox, repo, &[include("a.txt")]);
        let commit = cli
            .create_commit(repo, &candidate.tree, &candidate.base, "h")
            .expect("commit")
            .commit;
        cli.create_ref(repo, "refs/omnifrons/handoffs/agent-1/h9", &commit)
            .expect("ref");
        assert_eq!(
            cli.push_commit(repo, "origin", &commit, REF).expect("push"),
            PushOutcome::Created
        );
        let fetched = cli
            .fetch_ref(repo, "origin", REF, "refs/omnifrons/received/h9")
            .expect("fetch");
        assert_eq!(fetched, FetchOutcome::Fetched(commit.clone()));
        cli.list_remote_refs(repo, "origin", &["refs/omnifrons/*"])
            .expect("ls-remote");
        cli.add_detached_worktree(repo, worktree, &commit)
            .expect("worktree");
        cli.delete_remote_ref(repo, "origin", REF, &commit)
            .expect("delete remote");
        cli.delete_ref(repo, "refs/omnifrons/handoffs/agent-1/h9", &commit)
            .expect("delete ref");
    }

    #[test]
    fn no_hook_runs() {
        let sandbox = Sandbox::new("hooks");
        let (repo, _bare, _first, _second) = publisher(&sandbox);
        let marker = sandbox.path("hook-ran");
        for hook in HOOKS {
            script(
                &repo.join(".git/hooks").join(hook),
                &format!("echo {hook} >> '{}'", marker.display()),
            );
        }
        // Positive control: the hooks are live for plain Git.
        sandbox.git(&repo, &["update-ref", "refs/control", "HEAD"]);
        assert!(marker.exists(), "the control hook did not run");
        std::fs::remove_file(&marker).unwrap();

        every_operation(&sandbox, &repo, &sandbox.path("hooked-worktree"));
        let ran = std::fs::read_to_string(&marker).unwrap_or_default();
        assert!(ran.is_empty(), "hooks ran: {ran}");
    }

    #[test]
    fn no_filter_runs_and_blobs_are_the_raw_bytes() {
        let sandbox = Sandbox::new("filters");
        let (repo, _bare, _first, _second) = publisher(&sandbox);
        let marker = sandbox.path("filter-ran");
        let m = marker.display();
        // `mark`: clean and smudge commands; `proc`: a long-running process
        // filter (Git prefers `process` over `clean`/`smudge`, so each
        // driver has only one kind). Both are required: a filter that
        // fails, or that Git skips, would be fatal.
        let clean = format!("sh -c 'echo clean >> \"{m}\"; tr a-z A-Z'");
        let smudge = format!("sh -c 'echo smudge >> \"{m}\"; cat'");
        let process = format!("sh -c 'echo process >> \"{m}\"; exit 1'");
        sandbox.git(&repo, &["config", "filter.mark.clean", clean.as_str()]);
        sandbox.git(&repo, &["config", "filter.mark.smudge", smudge.as_str()]);
        sandbox.git(&repo, &["config", "filter.mark.required", "true"]);
        sandbox.git(&repo, &["config", "filter.proc.process", process.as_str()]);
        sandbox.git(&repo, &["config", "filter.proc.required", "true"]);
        write(
            &repo,
            ".gitattributes",
            b"*.txt filter=mark\n*.dat filter=proc\n",
        );
        let lenient = [
            "-c",
            "filter.mark.required=false",
            "-c",
            "filter.proc.required=false",
        ];
        sandbox.git(&repo, &[&lenient[..], &["add", ".gitattributes"]].concat());
        sandbox.git(
            &repo,
            &[&lenient[..], &["commit", "-q", "-m", "attributes"]].concat(),
        );
        // Positive controls: both drivers are live for plain Git.
        sandbox.git(&repo, &["hash-object", "--path=a.txt", "a.txt"]);
        sandbox.git(
            &repo,
            &[&lenient[..], &["hash-object", "--path=x.dat", "a.txt"]].concat(),
        );
        let ran = std::fs::read_to_string(&marker).expect("the control filters ran");
        assert!(
            ran.contains("clean") && ran.contains("process"),
            "controls: {ran}"
        );
        std::fs::remove_file(&marker).unwrap();
        // Same bytes, new stat data, so a status must look at the content.
        backdate(&repo.join("a.txt"));
        write(&repo, "new.txt", b"lowercase bytes\n");
        write(&repo, "new.dat", b"process bytes\n");

        sandbox.cli.status(&repo).expect("status");
        let base = sandbox.oid(&repo, "HEAD");
        let selections = [include("new.txt"), include("new.dat")];
        let request = CandidateRequest {
            base: &base,
            selections: &selections,
            max_file_bytes: 1024,
        };
        let candidate = sandbox
            .cli
            .build_candidate_tree(&repo, &request)
            .expect("candidate");
        for (path, raw) in [
            ("new.txt", &b"lowercase bytes\n"[..]),
            ("new.dat", b"process bytes\n"),
        ] {
            let entry = candidate
                .written
                .iter()
                .find(|e| e.path == GitPath::from(path))
                .unwrap();
            let blob = sandbox
                .cli
                .read_blob(&repo, &entry.oid, 1024)
                .expect("blob");
            assert_eq!(blob, raw, "{path}: the blob is not the raw bytes");
        }
        let commit = sandbox
            .cli
            .create_commit(&repo, &candidate.tree, &base, "f")
            .expect("commit")
            .commit;
        let target = sandbox.path("filtered-worktree");
        sandbox
            .cli
            .add_detached_worktree(&repo, &target, &commit)
            .expect("worktree");
        assert_eq!(
            std::fs::read(target.join("new.txt")).unwrap(),
            b"lowercase bytes\n"
        );
        assert_eq!(
            std::fs::read(target.join("new.dat")).unwrap(),
            b"process bytes\n"
        );
        let ran = std::fs::read_to_string(&marker).unwrap_or_default();
        assert!(ran.is_empty(), "filters ran: {ran}");
    }

    /// Git splits a `-c` option at its first `=`, so no `-c` can turn off
    /// a filter driver whose name holds one: the calls that would run it
    /// are refused instead.
    #[test]
    fn a_filter_driver_no_option_can_turn_off_refuses_the_call() {
        let sandbox = Sandbox::new("filter-name");
        let (repo, _bare, _first, _second) = publisher(&sandbox);
        let marker = sandbox.path("filter-ran");
        let m = marker.display();
        let clean = format!("sh -c 'echo clean >> \"{m}\"; cat'");
        let smudge = format!("sh -c 'echo smudge >> \"{m}\"; cat'");
        sandbox.git(&repo, &["config", "filter.a=b.clean", clean.as_str()]);
        sandbox.git(&repo, &["config", "filter.a=b.smudge", smudge.as_str()]);
        write(&repo, ".gitattributes", b"*.txt filter=a=b\n");
        sandbox.git(&repo, &["add", ".gitattributes"]);
        sandbox.git(&repo, &["commit", "-q", "-m", "attributes"]);
        // Positive control: the driver is live for plain Git.
        sandbox.git(&repo, &["hash-object", "--path=a.txt", "a.txt"]);
        assert!(marker.exists(), "the control filter did not run");
        std::fs::remove_file(&marker).unwrap();
        // Same bytes, new stat data, so a status must look at the content.
        backdate(&repo.join("a.txt"));
        let head = sandbox.oid(&repo, "HEAD");

        let refused = |result: Result<(), GitError>| match result {
            Err(GitError::UnsupportedFilterDriver { driver }) => assert_eq!(driver, "a=b"),
            other => panic!("expected a refusal, got {other:?}"),
        };
        refused(sandbox.cli.status(&repo).map(drop));
        let target = sandbox.path("filtered-worktree");
        refused(sandbox.cli.add_detached_worktree(&repo, &target, &head));
        assert!(!target.exists(), "a worktree was created");
        let ran = std::fs::read_to_string(&marker).unwrap_or_default();
        assert!(ran.is_empty(), "filters ran: {ran}");
    }

    /// A delete the second push URL refuses (a server hook) is that
    /// refusal, though the first URL deleted the ref. Retried with the ref
    /// gone from the first URL, the refusal still stands over the first
    /// URL's stale lease: callers settle a step on a stale lease (the ref
    /// is gone or elsewhere), never while a URL still holds the ref
    /// (finding I).
    #[test]
    fn a_remote_ref_is_deleted_only_when_every_push_url_deletes_it() {
        let sandbox = Sandbox::new("delete-urls");
        let (repo, bare, first, _second) = publisher(&sandbox);
        let other = sandbox.init_bare("other.git");
        push_urls(&sandbox, &repo, &[&bare, &other]);
        assert_eq!(
            sandbox
                .cli
                .push_commit(&repo, "origin", &first, REF)
                .expect("push"),
            PushOutcome::Created
        );
        let deny = sandbox.path("deny");
        script(
            &other.join("hooks").join("pre-receive"),
            &format!(
                "cat >/dev/null\n[ -e '{}' ] || exit 0\necho 'deletion denied' >&2\nexit 1",
                deny.display()
            ),
        );
        std::fs::write(&deny, "").expect("deny");
        let delete = || {
            sandbox
                .cli
                .delete_remote_ref(&repo, "origin", REF, &first)
                .expect("delete")
        };
        let refused = delete();
        assert!(
            matches!(
                refused,
                DeleteOutcome::Rejected(Rejection::RemoteRejected(_))
            ),
            "{refused:?}"
        );
        assert_eq!(ref_in(&sandbox, &bare, REF), None);
        assert_eq!(ref_in(&sandbox, &other, REF), Some(first.clone()));
        let retried = delete();
        assert!(
            matches!(
                retried,
                DeleteOutcome::Rejected(Rejection::RemoteRejected(_))
            ),
            "{retried:?}"
        );
        // The refusal lifted, the second URL deletes; the first, already
        // without the ref, reports its stale lease.
        std::fs::remove_file(&deny).expect("allow");
        assert_eq!(delete(), DeleteOutcome::Rejected(Rejection::StaleLease));
        assert_eq!(ref_in(&sandbox, &other, REF), None);
    }
}
