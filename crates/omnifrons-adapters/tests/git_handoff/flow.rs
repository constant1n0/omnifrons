//! One handoff from a sender to a receiver, through a bare upstream.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use omnifrons_adapters::{FsHandoffStore, GitCli, Sha2Hasher};
use omnifrons_app::clock::Clock;
use omnifrons_app::handoff::store::{HandoffStore as _, Role, Terminal};
use omnifrons_app::handoff::{
    Claim, ClaimRequest, ConsentCheck, HandoffError, HandoffPorts, HarnessRun, PrepareRequest,
    Published, approve, check_consent, claim, confirm_public_remote, grant_consent, list_remote,
    prepare, publish, receive_preview,
};
use omnifrons_domain::handoff::candidate::ExclusionClass;
use omnifrons_domain::handoff::ids::{LogicalAgentId, ManagedRef};
use omnifrons_domain::handoff::manifest::RepoPath;
use omnifrons_domain::handoff::state::HandoffState;
use omnifrons_domain::outbox::OutboxPath;

use crate::support::{Sandbox, index_bytes, write};

struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }
}

/// One device: a repository and its own store.
struct Device<'a> {
    repo: PathBuf,
    git: &'a GitCli,
    store: FsHandoffStore,
}

impl Device<'_> {
    fn ports(&self) -> HandoffPorts<'_> {
        HandoffPorts {
            git: self.git,
            store: &self.store,
            hasher: &Sha2Hasher,
            clock: &SystemClock,
        }
    }

    /// Grant consent for the upstream as shown; the findings name the
    /// fake SSH command.
    fn consent(&self) {
        let ConsentCheck::Needed(request) =
            check_consent(&self.ports(), &self.repo).expect("check consent")
        else {
            panic!("consent was already granted");
        };
        let keys: Vec<&str> = request.findings.iter().map(|f| f.key.as_str()).collect();
        assert!(keys.contains(&"core.sshcommand"), "{keys:?}");
        assert!(keys.contains(&"remote.origin.url"), "{keys:?}");
        grant_consent(&self.ports(), &self.repo, &request.remote, &request.digest).expect("grant");
    }
}

/// What must not move in a checkout: `HEAD`, the branch, the index bytes.
fn checkout_state(sandbox: &Sandbox, repo: &Path) -> (String, String, Vec<u8>) {
    (
        sandbox.git(repo, &["rev-parse", "HEAD"]),
        sandbox.git(repo, &["symbolic-ref", "HEAD"]),
        index_bytes(repo),
    )
}

/// Point `repo`'s `origin` at `bare` over the fake SSH transport.
fn use_fake_ssh(sandbox: &Sandbox, repo: &Path, bare: &Path, ssh: &Path) {
    let url = format!("ssh://example.invalid{}", bare.display());
    sandbox.git(repo, &["remote", "set-url", "origin", &url]);
    sandbox.git(
        repo,
        &["config", "core.sshCommand", ssh.to_str().expect("utf-8")],
    );
    sandbox.git(repo, &["config", "ssh.variant", "simple"]);
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).expect("canonical path")
}

/// Two clones of one project whose upstream is a bare repository reached
/// over the fake SSH transport.
struct Fixture {
    sender_repo: PathBuf,
    receiver_repo: PathBuf,
    bare: PathBuf,
    base_commit: String,
}

#[test]
fn a_handoff_travels_to_a_second_clone_without_moving_either_checkout() {
    let sandbox = Sandbox::new("handoff");
    let fixture = fixture(&sandbox);
    let published = send(&sandbox, &fixture);
    let claimed = receive(&sandbox, &fixture, &published);
    prepare_from_the_claim(&sandbox, &fixture, &claimed);
}

fn fixture(sandbox: &Sandbox) -> Fixture {
    use std::os::unix::fs::PermissionsExt as _;
    let root = sandbox.path("");
    // The simple SSH variant runs `<command> <host> "git-upload-pack '<path>'"`.
    let ssh = sandbox.path("fake-ssh.sh");
    std::fs::write(&ssh, "#!/bin/sh\nshift\nexec sh -c \"git ${1#git-}\"\n").expect("ssh");
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let files: [(&str, &[u8]); 3] = [
        ("a.txt", b"a\n"),
        ("old.txt", b"old\n"),
        (".gitignore", b"*.log\n"),
    ];
    let sender_repo = sandbox.init_repo("sender", &files);
    let bare = sandbox.path("remote.git");
    sandbox.git(
        &root,
        &[
            "clone",
            "-q",
            "--bare",
            sender_repo.to_str().unwrap(),
            bare.to_str().unwrap(),
        ],
    );
    sandbox.git(
        &sender_repo,
        &["remote", "add", "origin", bare.to_str().unwrap()],
    );
    use_fake_ssh(sandbox, &sender_repo, &bare, &ssh);
    sandbox.git(&sender_repo, &["fetch", "-q", "origin"]);
    sandbox.git(
        &sender_repo,
        &["branch", "-q", "--set-upstream-to", "origin/main"],
    );
    let receiver_repo = sandbox.path("receiver");
    sandbox.git(
        &root,
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            receiver_repo.to_str().unwrap(),
        ],
    );
    use_fake_ssh(sandbox, &receiver_repo, &bare, &ssh);
    let base_commit = sandbox.git(&sender_repo, &["rev-parse", "HEAD"]);
    Fixture {
        sender_repo,
        receiver_repo,
        bare,
        base_commit,
    }
}

/// Prepare, approve, consent, confirm and publish on the sender.
fn send(sandbox: &Sandbox, fixture: &Fixture) -> Published {
    let Fixture {
        sender_repo,
        bare,
        base_commit,
        ..
    } = fixture;
    write(sender_repo, "a.txt", b"changed\n");
    std::fs::remove_file(sender_repo.join("old.txt")).expect("delete");
    write(sender_repo, "new.txt", b"new\n");
    write(sender_repo, "scratch.txt", b"not selected\n");
    write(sender_repo, "debug.log", b"ignored\n");
    let sender = Device {
        repo: canonical(sender_repo),
        git: &sandbox.cli,
        store: FsHandoffStore::under(&sandbox.path("sender-data")),
    };
    let sender_before = checkout_state(sandbox, sender_repo);

    let prepared = prepare(
        &sender.ports(),
        PrepareRequest {
            repo: sender.repo.clone(),
            agent: LogicalAgentId::new("agent-1").expect("agent"),
            harness: HarnessRun {
                run: None,
                terminal: None,
                adapter: None,
            },
            outbox: OutboxPath::default_path(),
            selected: vec![RepoPath::new("new.txt").expect("path")],
        },
    )
    .expect("prepare");
    let preview = &prepared.preview;
    let names = |entries: Vec<&omnifrons_domain::handoff::manifest::ManifestEntry>| -> Vec<String> {
        entries.iter().map(|e| e.path().to_string()).collect()
    };
    assert_eq!(names(preview.tracked_changes().collect()), ["a.txt"]);
    assert_eq!(names(preview.deletions().collect()), ["old.txt"]);
    assert_eq!(names(preview.selected_untracked().collect()), ["new.txt"]);
    let excluded: Vec<(String, ExclusionClass)> = preview
        .exclusions()
        .iter()
        .map(|e| (e.path.to_string(), e.class))
        .collect();
    assert_eq!(
        excluded,
        [
            ("debug.log".into(), ExclusionClass::Ignored),
            ("scratch.txt".into(), ExclusionClass::UntrackedNotSelected),
        ]
    );
    assert!(!preview.is_blocked(), "{:?}", preview.path_blocks());
    let id = preview.handoff().clone();
    approve(&sender.ports(), &sender.repo, &id).expect("approve");
    assert!(matches!(
        publish(&sender.ports(), &sender.repo, &id),
        Err(HandoffError::ConsentNeeded(_))
    ));
    sender.consent();
    assert_eq!(
        publish(&sender.ports(), &sender.repo, &id),
        Err(HandoffError::PublicRemoteNotConfirmed)
    );
    confirm_public_remote(&sender.ports(), &id).expect("confirm");
    let published = publish(&sender.ports(), &sender.repo, &id).expect("publish");

    let managed = ManagedRef::new(LogicalAgentId::new("agent-1").expect("agent"), id);
    let commit = published.commit.to_string();
    assert_eq!(published.managed_ref, managed);
    assert_eq!(published.state, HandoffState::PublishedUnverified);
    assert_eq!(
        sandbox.git(bare, &["rev-parse", &managed.to_string()]),
        commit
    );
    assert_eq!(
        sandbox.git(sender_repo, &["rev-parse", &managed.to_string()]),
        commit
    );
    assert_eq!(
        sandbox.git(sender_repo, &["rev-parse", &format!("{commit}^@")]),
        *base_commit
    );
    assert_eq!(
        sandbox.git(sender_repo, &["show", &format!("{commit}:new.txt")]),
        "new"
    );
    for absent in ["old.txt", "scratch.txt", "debug.log"] {
        let path = format!("{commit}:{absent}");
        assert!(
            !sandbox
                .try_git(sender_repo, &["cat-file", "-e", &path])
                .status
                .success(),
            "{absent}"
        );
    }
    assert_eq!(checkout_state(sandbox, sender_repo), sender_before);
    published
}

/// List, preview and claim on the receiver.
fn receive(sandbox: &Sandbox, fixture: &Fixture, published: &Published) -> Claim {
    let Fixture {
        receiver_repo,
        bare,
        base_commit,
        ..
    } = fixture;
    let id = published.handoff.clone();
    let managed = published.managed_ref.clone();
    let commit = published.commit.to_string();

    // The receiver: a second clone, its own store and consent.
    let receiver = Device {
        repo: canonical(receiver_repo),
        git: &sandbox.cli,
        store: FsHandoffStore::under(&sandbox.path("receiver-data")),
    };
    let receiver_before = checkout_state(sandbox, receiver_repo);
    assert!(matches!(
        list_remote(&receiver.ports(), &receiver.repo),
        Err(HandoffError::ConsentNeeded(_))
    ));
    receiver.consent();
    let listing = list_remote(&receiver.ports(), &receiver.repo).expect("list");
    assert_eq!(listing.handoffs.len(), 1);
    let listed = &listing.handoffs[0];
    assert_eq!(
        (&listed.managed_ref, listed.stale, listed.received),
        (&managed, false, None)
    );

    let previewed = receive_preview(&receiver.ports(), &receiver.repo, &managed).expect("preview");

    assert_eq!(previewed.commit, published.commit);
    assert_eq!(previewed.base.to_string(), *base_commit);
    assert_eq!(previewed.state, HandoffState::PublishedUnverified);
    assert_eq!(previewed.remote, "origin");
    let changed: Vec<String> = previewed
        .manifest
        .entries()
        .iter()
        .map(|e| e.path().to_string())
        .collect();
    assert_eq!(changed, ["a.txt", "new.txt", "old.txt"]);
    let received_ref = format!("refs/omnifrons/received/agent-1/{id}");
    assert_eq!(
        sandbox.git(receiver_repo, &["rev-parse", &received_ref]),
        commit
    );
    assert_eq!(checkout_state(sandbox, receiver_repo), receiver_before);
    assert_eq!(
        std::fs::read(receiver_repo.join("a.txt")).expect("a.txt"),
        b"a\n"
    );

    let request = ClaimRequest {
        repo: receiver.repo.clone(),
        managed_ref: managed.clone(),
        worktree: None,
    };
    let claimed = claim(&receiver.ports(), request.clone()).expect("claim");

    let expected = receiver
        .repo
        .with_file_name("receiver-handoffs")
        .join(id.as_str());
    assert_eq!(claimed.worktree, expected);
    assert_eq!(claimed.state, HandoffState::Claimed);
    assert_eq!(sandbox.git(&expected, &["rev-parse", "HEAD"]), commit);
    assert_eq!(
        std::fs::read(expected.join("new.txt")).expect("new.txt"),
        b"new\n"
    );
    assert_eq!(
        std::fs::read(expected.join("a.txt")).expect("a.txt"),
        b"changed\n"
    );
    assert!(!expected.join("old.txt").exists());
    assert_eq!(checkout_state(sandbox, receiver_repo), receiver_before);
    assert_eq!(
        std::fs::read(receiver_repo.join("a.txt")).expect("a.txt"),
        b"a\n"
    );
    assert_eq!(
        sandbox.git(bare, &["for-each-ref", "refs/omnifrons"]),
        "",
        "the remote ref is gone"
    );
    assert_eq!(
        receiver.store.terminal(Role::Receiver, &id),
        Ok(Some(Terminal::Claimed))
    );
    assert_eq!(
        claim(&receiver.ports(), request),
        Ok(claimed.clone()),
        "acknowledged again"
    );
    claimed
}

/// The claimed worktree is a linked worktree of the receiver's clone: its
/// `.git` file redirects to `<receiver>/.git/worktrees/<id>`, a
/// registration that names this worktree back. That legitimate
/// redirection is accepted, so the work continues there (on a branch
/// tracking the upstream) and is handed back from it: prepared, approved
/// and published, the main repository's configuration it shares going
/// through the consent per remote, with its `HEAD` left where it was.
fn prepare_from_the_claim(sandbox: &Sandbox, fixture: &Fixture, claimed: &Claim) {
    let worktree = canonical(&claimed.worktree);
    let dot_git = std::fs::read_to_string(worktree.join(".git")).expect(".git file");
    assert!(dot_git.starts_with("gitdir: "), "{dot_git}");
    sandbox.git(&worktree, &["switch", "-q", "-c", "continued"]);
    sandbox.git(
        &worktree,
        &["branch", "-q", "--set-upstream-to", "origin/main"],
    );
    write(&worktree, "a.txt", b"returned\n");
    let head = sandbox.git(&worktree, &["rev-parse", "HEAD"]);
    let device = Device {
        repo: worktree.clone(),
        git: &sandbox.cli,
        store: FsHandoffStore::under(&sandbox.path("receiver-data")),
    };

    let prepared = prepare(
        &device.ports(),
        PrepareRequest {
            repo: worktree.clone(),
            agent: LogicalAgentId::new("agent-1").expect("agent"),
            harness: HarnessRun {
                run: None,
                terminal: None,
                adapter: None,
            },
            outbox: OutboxPath::default_path(),
            selected: Vec::new(),
        },
    )
    .expect("prepare from the claimed worktree");

    let changed: Vec<String> = prepared
        .preview
        .tracked_changes()
        .map(|e| e.path().to_string())
        .collect();
    assert_eq!(changed, ["a.txt"]);
    assert!(!prepared.preview.is_blocked(), "{:?}", prepared.preview);
    assert!(prepared.recorded);
    assert_eq!(prepared.remote.as_deref(), Some("origin"));
    let id = prepared.preview.handoff().clone();
    approve(&device.ports(), &worktree, &id).expect("approve from the claimed worktree");
    // The configuration is the main repository's, shared: the grant made
    // in the receiver's checkout holds, and a change made there to it is
    // asked for again from the worktree.
    assert!(matches!(
        check_consent(&device.ports(), &worktree),
        Ok(ConsentCheck::Granted { .. })
    ));
    sandbox.git(
        &fixture.receiver_repo,
        &["config", "http.proxy", "http://proxy.example.invalid:3128"],
    );
    let ConsentCheck::Needed(request) =
        check_consent(&device.ports(), &worktree).expect("check consent")
    else {
        panic!("a changed main configuration needs consent again");
    };
    let keys: Vec<&str> = request.findings.iter().map(|f| f.key.as_str()).collect();
    assert!(keys.contains(&"http.proxy"), "{keys:?}");
    grant_consent(&device.ports(), &worktree, &request.remote, &request.digest).expect("grant");
    confirm_public_remote(&device.ports(), &id).expect("confirm");
    let published = publish(&device.ports(), &worktree, &id).expect("publish back");

    let commit = published.commit.to_string();
    assert_eq!(
        sandbox.git(
            &fixture.bare,
            &["rev-parse", &published.managed_ref.to_string()]
        ),
        commit
    );
    assert_eq!(
        sandbox.git(&worktree, &["rev-parse", &format!("{commit}^@")]),
        head
    );
    assert_eq!(
        sandbox.git(&worktree, &["show", &format!("{commit}:a.txt")]),
        "returned"
    );
    assert_eq!(sandbox.git(&worktree, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        sandbox.git(&worktree, &["symbolic-ref", "HEAD"]),
        "refs/heads/continued"
    );
}

/// A claim run from a linked worktree of the receiver's clone (accepted
/// since L31): a path inside the main checkout is refused before
/// anything is created (`git worktree add` would nest the new checkout
/// inside it), and the default lands beside the linked worktree, outside
/// every worktree of the repository.
#[test]
fn a_claim_from_a_linked_worktree_nests_inside_no_worktree() {
    let sandbox = Sandbox::new("handoff-linked");
    let fixture = fixture(&sandbox);
    let published = send(&sandbox, &fixture);
    let main = canonical(&fixture.receiver_repo);
    let linked = sandbox.path("receiver-worktrees").join("linked");
    sandbox.git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "--track",
            "-b",
            "linked",
            linked.to_str().unwrap(),
            "origin/main",
        ],
    );
    let linked = canonical(&linked);
    let receiver = Device {
        repo: linked.clone(),
        git: &sandbox.cli,
        store: FsHandoffStore::under(&sandbox.path("receiver-data")),
    };
    receiver.consent();
    receive_preview(&receiver.ports(), &linked, &published.managed_ref)
        .expect("preview from the linked worktree");

    let nested = main.join("nested");
    let request = ClaimRequest {
        repo: linked.clone(),
        managed_ref: published.managed_ref.clone(),
        worktree: Some(nested.clone()),
    };
    assert_eq!(
        claim(&receiver.ports(), request.clone()),
        Err(HandoffError::WorktreePathRefused)
    );
    assert!(!nested.exists(), "nothing was created");

    let claimed = claim(
        &receiver.ports(),
        ClaimRequest {
            worktree: None,
            ..request
        },
    )
    .expect("claim from the linked worktree");
    let expected = linked
        .with_file_name("linked-handoffs")
        .join(published.handoff.as_str());
    assert_eq!(claimed.worktree, expected);
    assert_eq!(
        sandbox.git(&expected, &["rev-parse", "HEAD"]),
        published.commit.to_string()
    );
    for root in [&main, &linked] {
        assert!(!expected.starts_with(root), "{}", root.display());
    }
}
