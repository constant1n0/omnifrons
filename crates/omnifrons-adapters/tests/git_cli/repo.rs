//! S2, S5, S9: repository facts (HEAD, branch, upstream and its URL after
//! `insteadOf`, root commits, divergent state), commits, trees, blobs, and
//! attributes.

use std::path::{Path, PathBuf};

use omnifrons_adapters::git_cli::{
    AttrValue, DivergentState, FileMode, GitError, GitPath, ObjectFormat, ObjectId, RemoteUrl,
    looks_like_lfs_pointer,
};

use crate::support::{Sandbox, write};

#[test]
fn facts_resolve_head_branch_upstream_rewritten_url_and_roots() {
    let sandbox = Sandbox::new("facts");
    let bare = sandbox.init_bare("remote.git");
    let repo = sandbox.init_repo("repo", &[("a.txt", b"a\n")]);
    let first = sandbox.oid(&repo, "HEAD");
    let bare_url = bare.to_str().unwrap().to_owned();
    let rewrite = format!("url.{bare_url}.insteadOf");
    sandbox.git(&repo, &["config", rewrite.as_str(), "handoff-alias:"]);
    sandbox.git(&repo, &["remote", "add", "origin", "handoff-alias:"]);
    sandbox.git(&repo, &["push", "-q", "-u", "origin", "main"]);
    // A second, unrelated root merged in.
    sandbox.git(&repo, &["checkout", "-q", "--orphan", "island"]);
    sandbox.git(&repo, &["rm", "-q", "-rf", "."]);
    write(&repo, "island.txt", b"island\n");
    let island = sandbox.commit_all(&repo, "island root");
    sandbox.git(&repo, &["checkout", "-q", "main"]);
    sandbox.git(
        &repo,
        &[
            "merge",
            "-q",
            "--allow-unrelated-histories",
            "-m",
            "join",
            "island",
        ],
    );
    let head = sandbox.oid(&repo, "HEAD");

    let facts = sandbox.cli.repository_facts(&repo).expect("facts");
    assert_eq!(canonical(&facts.top_level), canonical(&repo));
    assert_eq!(facts.object_format, ObjectFormat::Sha1);
    assert!(!facts.shallow);
    assert_eq!(facts.head, Some(head));
    assert_eq!(facts.branch.as_deref(), Some("refs/heads/main"));
    assert_eq!(facts.upstream_remote.as_deref(), Some("origin"));
    let urls = facts.upstream_urls.expect("upstream urls");
    assert_eq!(texts(&urls.fetch), [bare_url.as_str()]);
    assert_eq!(texts(&urls.push), [bare_url.as_str()]);
    let mut roots = vec![first, island];
    roots.sort();
    assert_eq!(facts.root_commits, roots);
    assert!(facts.divergent.is_empty(), "{:?}", facts.divergent);

    sandbox.git(&repo, &["checkout", "-q", "--detach"]);
    let detached = sandbox.cli.repository_facts(&repo).expect("detached facts");
    assert_eq!((detached.branch, detached.upstream_remote), (None, None));
}

fn texts(urls: &[RemoteUrl]) -> Vec<&str> {
    urls.iter().map(RemoteUrl::as_str).collect()
}

/// `git push <remote>` goes to every push URL: each one is listed, as Git
/// rewrites it, so the URL policy can see them all.
#[test]
fn remote_urls_list_every_fetch_and_push_url_after_rewriting() {
    let sandbox = Sandbox::new("remote-urls");
    let repo = sandbox.init_repo("repo", &[("a.txt", b"a\n")]);
    let git = |args: &[&str]| sandbox.git(&repo, args);
    git(&["remote", "add", "origin", "https://example.invalid/a.git"]);
    git(&["config", "--add", "remote.origin.url", "alias:b.git"]);
    git(&["config", "url.ssh://example.invalid/.insteadOf", "alias:"]);
    let urls = sandbox.cli.remote_urls(&repo, "origin").expect("urls");
    let both = [
        "https://example.invalid/a.git",
        "ssh://example.invalid/b.git",
    ];
    assert_eq!(texts(&urls.fetch), both);
    assert_eq!(texts(&urls.push), both);

    // A `pushInsteadOf` that matches only the first `url` makes it the
    // only push URL (Git's rule), while fetches keep both.
    git(&[
        "config",
        "url.ssh://push.invalid/.pushInsteadOf",
        "https://example.invalid/",
    ]);
    let urls = sandbox.cli.remote_urls(&repo, "origin").expect("urls");
    assert_eq!(texts(&urls.fetch), both);
    assert_eq!(texts(&urls.push), ["ssh://push.invalid/a.git"]);

    // `pushurl`s replace the `url`s for a push, every one of them listed.
    git(&["config", "--add", "remote.origin.pushurl", "alias:p1.git"]);
    git(&["config", "--add", "remote.origin.pushurl", "/srv/p2.git"]);
    let urls = sandbox.cli.remote_urls(&repo, "origin").expect("urls");
    assert_eq!(texts(&urls.fetch), both);
    assert_eq!(
        texts(&urls.push),
        ["ssh://example.invalid/p1.git", "/srv/p2.git"]
    );

    // A URL used directly is its own only fetch and push URL.
    let direct = sandbox.cli.remote_urls(&repo, "alias:x.git").expect("urls");
    assert_eq!(texts(&direct.fetch), ["ssh://example.invalid/x.git"]);
    assert_eq!(texts(&direct.push), ["ssh://example.invalid/x.git"]);
}

#[test]
fn an_unborn_branch_has_no_head_and_no_roots() {
    let sandbox = Sandbox::new("facts-unborn");
    let repo = sandbox.path("empty");
    std::fs::create_dir_all(&repo).unwrap();
    sandbox.git(&repo, &["init", "-q"]);
    let facts = sandbox.cli.repository_facts(&repo).expect("facts");
    assert_eq!(facts.head, None);
    assert_eq!(facts.branch.as_deref(), Some("refs/heads/main"));
    assert!(facts.root_commits.is_empty());
    assert!(facts.upstream_remote.is_none());
}

fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().expect("canonical path")
}

/// The facts name the Git directory and the common directory as Git
/// resolved them: inside the worktree for an ordinary checkout, outside it
/// for a linked worktree (its `.git` file redirects to the main
/// repository), which a caller can then check: a linked worktree its
/// repository registered back is accepted, any other `gitdir:`
/// redirection outside the workspace refused (TM-001).
#[test]
fn facts_name_the_git_directory_and_the_common_directory() {
    let sandbox = Sandbox::new("facts-gitdir");
    let repo = sandbox.init_repo("repo", &[("a.txt", b"a\n")]);
    let facts = sandbox.cli.repository_facts(&repo).expect("facts");
    assert_eq!(canonical(&facts.git_dir), canonical(&repo.join(".git")));
    assert_eq!(canonical(&facts.common_dir), canonical(&repo.join(".git")));

    let linked = sandbox.path("linked");
    sandbox.git(
        &repo,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            linked.to_str().unwrap(),
        ],
    );
    let facts = sandbox.cli.repository_facts(&linked).expect("linked facts");
    assert_eq!(canonical(&facts.top_level), canonical(&linked));
    assert_eq!(
        canonical(&facts.git_dir),
        canonical(&repo.join(".git").join("worktrees").join("linked"))
    );
    assert_eq!(canonical(&facts.common_dir), canonical(&repo.join(".git")));
}

/// A repository whose `main` and `other` branches both rewrite `a.txt`.
fn conflicting(sandbox: &Sandbox, name: &str) -> PathBuf {
    let repo = sandbox.init_repo(name, &[("a.txt", b"base\n")]);
    sandbox.git(&repo, &["checkout", "-q", "-b", "other"]);
    write(&repo, "a.txt", b"other\n");
    sandbox.commit_all(&repo, "other");
    sandbox.git(&repo, &["checkout", "-q", "main"]);
    write(&repo, "a.txt", b"main\n");
    sandbox.commit_all(&repo, "main");
    repo
}

#[test]
fn divergent_states_are_detected() {
    let sandbox = Sandbox::new("divergent");
    let divergent = |repo: &Path| sandbox.cli.repository_facts(repo).expect("facts").divergent;

    let merge = conflicting(&sandbox, "merge");
    assert!(
        !sandbox
            .try_git(&merge, &["merge", "-q", "other"])
            .status
            .success()
    );
    assert_eq!(
        divergent(&merge),
        [DivergentState::Merge, DivergentState::ConflictedIndex]
    );

    let pick = conflicting(&sandbox, "pick");
    assert!(
        !sandbox
            .try_git(&pick, &["cherry-pick", "other"])
            .status
            .success()
    );
    assert_eq!(
        divergent(&pick),
        [DivergentState::CherryPick, DivergentState::ConflictedIndex]
    );

    let rebase = conflicting(&sandbox, "rebase");
    sandbox.git(&rebase, &["checkout", "-q", "other"]);
    assert!(
        !sandbox
            .try_git(&rebase, &["rebase", "main"])
            .status
            .success()
    );
    assert_eq!(
        divergent(&rebase),
        [DivergentState::Rebase, DivergentState::ConflictedIndex]
    );

    let revert = conflicting(&sandbox, "revert");
    write(&revert, "a.txt", b"main again\n");
    sandbox.commit_all(&revert, "main again");
    assert!(
        !sandbox
            .try_git(&revert, &["revert", "--no-edit", "HEAD~1"])
            .status
            .success()
    );
    assert_eq!(
        divergent(&revert),
        [DivergentState::Revert, DivergentState::ConflictedIndex]
    );

    let bisect = conflicting(&sandbox, "bisect");
    sandbox.git(&bisect, &["bisect", "start"]);
    assert_eq!(divergent(&bisect), [DivergentState::Bisect]);
}

/// A commit larger than any handoff message (70 MiB against a 65 MiB
/// limit) is refused while it is read, never buffered whole.
#[test]
fn a_commit_over_the_output_limit_is_refused_while_it_is_read() {
    let sandbox = Sandbox::new("big-commit");
    let repo = sandbox.init_repo("repo", &[("a.txt", b"a\n")]);
    let message = sandbox.path("message.txt");
    let mut text = b"huge\n\n".to_vec();
    text.resize(70 * 1024 * 1024, b'x');
    std::fs::write(&message, text).expect("message");
    let tree = sandbox.git(&repo, &["rev-parse", "HEAD^{tree}"]);
    let commit = sandbox.git(
        &repo,
        &[
            "commit-tree",
            tree.as_str(),
            "-p",
            "HEAD",
            "-F",
            message.to_str().unwrap(),
        ],
    );
    let commit = ObjectId::parse(&commit).expect("oid");

    let error = sandbox
        .cli
        .commit_info(&repo, &commit)
        .expect_err("the commit is over the limit");

    assert!(
        matches!(
            error,
            GitError::OutputTooLarge {
                operation: "commit info",
                stream: "stdout",
                ..
            }
        ),
        "{error:?}"
    );
}

#[test]
fn commits_trees_blobs_and_ancestry_are_read() {
    let sandbox = Sandbox::new("objects");
    let repo = sandbox.init_repo("repo", &[("a.txt", b"a\n"), ("dir/b.txt", b"bee\n")]);
    let first = sandbox.oid(&repo, "HEAD");
    write(&repo, "a.txt", b"a, second\n");
    let second = sandbox.commit_all(&repo, "second");

    let info = sandbox
        .cli
        .commit_info(&repo, &second)
        .expect("commit info");
    assert_eq!(info.parents, std::slice::from_ref(&first));
    assert_eq!(info.tree, sandbox.oid(&repo, "HEAD^{tree}"));
    let entries = sandbox.cli.tree_entries(&repo, &second).expect("entries");
    let listed: Vec<(String, FileMode, Option<u64>)> = entries
        .iter()
        .map(|entry| (entry.path.to_string(), entry.mode, entry.size))
        .collect();
    assert_eq!(
        listed,
        [
            ("a.txt".to_owned(), FileMode::REGULAR, Some(10)),
            ("dir/b.txt".to_owned(), FileMode::REGULAR, Some(4)),
        ]
    );
    let blob = &entries[0].oid;
    assert_eq!(
        sandbox.cli.read_blob(&repo, blob, 1024).expect("blob"),
        b"a, second\n"
    );
    assert!(
        sandbox.cli.read_blob(&repo, blob, 4).is_err(),
        "a blob over the limit is refused"
    );
    assert!(
        sandbox
            .cli
            .is_ancestor(&repo, &first, &second)
            .expect("ancestry")
    );
    assert!(
        !sandbox
            .cli
            .is_ancestor(&repo, &second, &first)
            .expect("ancestry")
    );
    assert_eq!(
        sandbox.cli.resolve_commit(&repo, "HEAD").expect("resolve"),
        Some(second)
    );
    assert_eq!(
        sandbox
            .cli
            .resolve_commit(&repo, "refs/omnifrons/none")
            .expect("resolve"),
        None
    );
}

#[test]
fn attributes_and_lfs_pointers_are_recognised() {
    let sandbox = Sandbox::new("attributes");
    let repo = sandbox.init_repo(
        "repo",
        &[(
            ".gitattributes",
            b"*.bin filter=lfs diff=lfs\n*.txt -diff\n",
        )],
    );
    let paths = [
        GitPath::from("x.bin"),
        GitPath::from("y.txt"),
        GitPath::from("z.md"),
    ];
    let attributes = sandbox
        .cli
        .check_attributes(&repo, &["filter", "diff"], &paths)
        .expect("check-attr");
    let shown: Vec<(String, Vec<(String, AttrValue)>)> = attributes
        .into_iter()
        .map(|path| (path.path.to_string(), path.values))
        .collect();
    let lfs = AttrValue::Value("lfs".to_owned());
    assert_eq!(
        shown,
        [
            (
                "x.bin".to_owned(),
                vec![("filter".to_owned(), lfs.clone()), ("diff".to_owned(), lfs)]
            ),
            (
                "y.txt".to_owned(),
                vec![
                    ("filter".to_owned(), AttrValue::Unspecified),
                    ("diff".to_owned(), AttrValue::Unset)
                ]
            ),
            (
                "z.md".to_owned(),
                vec![
                    ("filter".to_owned(), AttrValue::Unspecified),
                    ("diff".to_owned(), AttrValue::Unspecified)
                ]
            ),
        ]
    );
    let pointer = b"version https://git-lfs.github.com/spec/v1\noid sha256:4d7a\nsize 12345\n";
    assert!(looks_like_lfs_pointer(pointer));
    assert!(!looks_like_lfs_pointer(b"version 2 of my notes\n"));
    assert!(!looks_like_lfs_pointer(b""));
}

/// Every registered worktree's root, from any of them: the main checkout
/// first, then each linked worktree, one whose directory is gone
/// included; a root holding a space or (Unix) a newline reads whole.
#[test]
fn worktree_roots_list_the_main_checkout_and_every_linked_worktree() {
    let sandbox = Sandbox::new("worktree-roots");
    let repo = sandbox.init_repo("repo", &[("a.txt", b"a\n")]);
    let mut linked = vec![sandbox.path("linked one"), sandbox.path("gone")];
    if cfg!(unix) {
        linked.push(sandbox.path("new\nline"));
    }
    for path in &linked {
        sandbox.git(
            &repo,
            &["worktree", "add", "-q", "--detach", path.to_str().unwrap()],
        );
    }
    std::fs::remove_dir_all(&linked[1]).expect("remove a linked worktree's directory");
    // The parent resolved (a temporary directory may sit behind a link),
    // the name as written.
    let resolved = |path: &Path| {
        std::fs::canonicalize(path.parent().expect("parent"))
            .expect("canonical parent")
            .join(path.file_name().expect("name"))
    };
    let mut expected: Vec<PathBuf> = linked.iter().map(|path| resolved(path)).collect();
    expected.sort();

    for from in [&repo, &linked[0]] {
        let roots = sandbox.cli.worktree_roots(from).expect("worktree roots");
        let mut roots: Vec<PathBuf> = roots.iter().map(|root| resolved(root)).collect();
        assert_eq!(roots.remove(0), resolved(&repo), "the main checkout first");
        roots.sort();
        assert_eq!(roots, expected, "from {}", from.display());
    }
}
