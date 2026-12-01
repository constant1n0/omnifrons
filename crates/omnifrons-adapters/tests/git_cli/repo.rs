//! S2, S5, S9: repository facts (HEAD, branch, upstream and its URL after
//! `insteadOf`, root commits, divergent state), commits, trees, blobs, and
//! attributes.

use std::path::{Path, PathBuf};

use omnifrons_adapters::git_cli::{
    AttrValue, DivergentState, FileMode, GitPath, ObjectFormat, looks_like_lfs_pointer,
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
    assert_eq!(urls.fetch.as_str(), bare_url);
    assert_eq!(urls.push.as_str(), bare_url);
    let mut roots = vec![first, island];
    roots.sort();
    assert_eq!(facts.root_commits, roots);
    assert!(facts.divergent.is_empty(), "{:?}", facts.divergent);

    sandbox.git(&repo, &["checkout", "-q", "--detach"]);
    let detached = sandbox.cli.repository_facts(&repo).expect("detached facts");
    assert_eq!((detached.branch, detached.upstream_remote), (None, None));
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
