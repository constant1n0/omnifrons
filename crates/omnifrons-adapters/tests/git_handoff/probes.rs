//! Specification probes for the portable-work handoff (S2-S10 of
//! `odd/tasks/portable-work-handoff.md`), over the real `GitCli` port and
//! `FsHandoffStore`, first written by the feature's independent verifier
//! and kept as regression tests: the URL policy on every remote URL,
//! retryable claim, cancel and cleanup under a refusing server hook,
//! consent re-asked on configuration changes, the preview's classes and
//! blocks, drift, interrupted publication, receiver validation, and no
//! hook or filter command run on either side.
//!
//! The bare remote's `pre-receive` hook refuses deletions while the
//! `deny-deletes` mark exists: `receive.denyDeletes` guards only
//! `refs/heads/`, not the custom `refs/omnifrons/` namespace.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use omnifrons_adapters::{FsHandoffStore, GitCli, Sha2Hasher};
use omnifrons_app::clock::Clock;
use omnifrons_app::handoff::{
    ClaimRequest, ConsentCheck, HandoffError, HandoffPorts, HarnessRun, PrepareRequest, Prepared,
    Published, RefCleanup, RemoteRejection, SentItem, StaleCleanup, UncertainReason, approve,
    cancel, check_consent, claim, cleanup_stale, confirm_public_remote, grant_consent, list_remote,
    list_sent, prepare, publish, receive_preview,
};
use omnifrons_domain::handoff::ids::{LogicalAgentId, ManagedRef};
use omnifrons_domain::handoff::manifest::RepoPath;
use omnifrons_domain::handoff::state::HandoffState;
use omnifrons_domain::outbox::OutboxPath;

use crate::support::{Sandbox, index_bytes, write};

struct FixedClock(SystemTime);

impl Clock for FixedClock {
    fn now(&self) -> SystemTime {
        self.0
    }
}

struct Device<'a> {
    repo: PathBuf,
    git: &'a GitCli,
    store: FsHandoffStore,
    clock: FixedClock,
}

impl Device<'_> {
    fn ports(&self) -> HandoffPorts<'_> {
        HandoffPorts {
            git: self.git,
            store: &self.store,
            hasher: &Sha2Hasher,
            clock: &self.clock,
        }
    }

    fn consent(&self) {
        if let ConsentCheck::Needed(request) =
            check_consent(&self.ports(), &self.repo).expect("check consent")
        {
            grant_consent(&self.ports(), &self.repo, &request.remote, &request.digest)
                .expect("grant");
        }
    }

    fn prepare(&self, selected: &[&str]) -> Prepared {
        prepare(
            &self.ports(),
            PrepareRequest {
                repo: self.repo.clone(),
                agent: LogicalAgentId::new("agent-1").expect("agent"),
                harness: HarnessRun {
                    run: None,
                    terminal: None,
                    adapter: None,
                },
                outbox: OutboxPath::default_path(),
                selected: selected
                    .iter()
                    .map(|p| RepoPath::new(*p).expect("path"))
                    .collect(),
                memory: omnifrons_domain::handoff::vector::MemoryPlane::NotObserved,
            },
        )
        .expect("prepare")
    }

    /// Prepare (a.txt changed), approve, consent, confirm and publish.
    fn send(&self, content: &[u8]) -> Result<Published, HandoffError> {
        write(&self.repo, "a.txt", content);
        let prepared = self.prepare(&[]);
        let id = prepared.preview.handoff().clone();
        approve(&self.ports(), &self.repo, &id).expect("approve");
        self.consent();
        confirm_public_remote(&self.ports(), &id).expect("confirm");
        publish(&self.ports(), &self.repo, &id)
    }
}

fn checkout_state(sandbox: &Sandbox, repo: &Path) -> (String, String, Vec<u8>) {
    (
        sandbox.git(repo, &["rev-parse", "HEAD"]),
        sandbox.git(repo, &["symbolic-ref", "HEAD"]),
        index_bytes(repo),
    )
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).expect("canonical path")
}

struct Fx {
    sender: PathBuf,
    receiver: PathBuf,
    bare: PathBuf,
    ssh_url: String,
    marks: PathBuf,
}

/// The fake SSH transport: `fail-push` makes receive-pack fail before it
/// runs; `hang-after-push` lets it finish, then hangs (the answer is lost).
fn fixture(sandbox: &Sandbox) -> Fx {
    use std::os::unix::fs::PermissionsExt as _;
    let root = sandbox.path("");
    let marks = sandbox.path("marks");
    std::fs::create_dir_all(&marks).expect("marks");
    let ssh = sandbox.path("fake-ssh.sh");
    let script = format!(
        "#!/bin/sh\nshift\ncase \"$1\" in git-receive-pack*)\n  \
         if [ -e {m}/fail-push ]; then echo 'fatal: simulated outage' >&2; exit 128; fi\n  \
         if [ -e {m}/hang-after-push ]; then sh -c \"git ${{1#git-}}\"; sleep 20; exit 0; fi;;\nesac\n\
         exec sh -c \"git ${{1#git-}}\"\n",
        m = marks.display()
    );
    std::fs::write(&ssh, script).expect("ssh");
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let files: [(&str, &[u8]); 3] = [
        ("a.txt", b"a\n"),
        ("old.txt", b"old\n"),
        (".gitignore", b"*.log\n"),
    ];
    let sender = sandbox.init_repo("sender", &files);
    let bare = sandbox.path("remote.git");
    sandbox.git(
        &root,
        &[
            "clone",
            "-q",
            "--bare",
            sender.to_str().unwrap(),
            bare.to_str().unwrap(),
        ],
    );
    let hook = bare.join("hooks/pre-receive");
    std::fs::write(
        &hook,
        format!(
            "#!/bin/sh\n[ -e {m}/deny-deletes ] || exit 0\nwhile read old new ref; do\n  case $new in 0000000000000000000000000000000000000000) echo 'deletion denied by policy' >&2; exit 1;; esac\ndone\nexit 0\n",
            m = marks.display()
        ),
    )
    .expect("hook");
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let ssh_url = format!("ssh://example.invalid{}", bare.display());
    sandbox.git(&sender, &["remote", "add", "origin", &ssh_url]);
    sandbox.git(
        &sender,
        &["config", "core.sshCommand", ssh.to_str().unwrap()],
    );
    sandbox.git(&sender, &["config", "ssh.variant", "simple"]);
    sandbox.git(&sender, &["fetch", "-q", "origin"]);
    sandbox.git(
        &sender,
        &["branch", "-q", "--set-upstream-to", "origin/main"],
    );
    let receiver = sandbox.path("receiver");
    sandbox.git(
        &root,
        &[
            "clone",
            "-q",
            bare.to_str().unwrap(),
            receiver.to_str().unwrap(),
        ],
    );
    sandbox.git(&receiver, &["remote", "set-url", "origin", &ssh_url]);
    sandbox.git(
        &receiver,
        &["config", "core.sshCommand", ssh.to_str().unwrap()],
    );
    sandbox.git(&receiver, &["config", "ssh.variant", "simple"]);
    Fx {
        sender: canonical(&sender),
        receiver: canonical(&receiver),
        bare,
        ssh_url,
        marks,
    }
}

fn device<'a>(sandbox: &'a Sandbox, repo: &Path, data: &str, clock: SystemTime) -> Device<'a> {
    Device {
        repo: repo.to_path_buf(),
        git: &sandbox.cli,
        store: FsHandoffStore::under(&sandbox.path(data)),
        clock: FixedClock(clock),
    }
}

fn remote_refs(sandbox: &Sandbox, bare: &Path) -> String {
    sandbox.git(
        bare,
        &[
            "for-each-ref",
            "--format=%(refname) %(objectname)",
            "refs/omnifrons",
        ],
    )
}

/// The state and reason of every sent row. An unreadable row is a failure
/// of the test, never a row to leave out.
fn sent_state(dev: &Device<'_>) -> Vec<(HandoffState, Option<UncertainReason>)> {
    list_sent(&dev.ports(), &dev.repo)
        .expect("list sent")
        .into_iter()
        .map(|item| match item {
            SentItem::Ready(s) => (s.state, s.reason),
            SentItem::Unreadable(entry) => panic!("unexpected unreadable sent row {entry:?}"),
        })
        .collect()
}

/// Prepare and approve a change on `dev`, then check that consent and
/// publication are both refused by the URL policy before Git reaches any
/// remote: `other` stays empty and the handoff stays `prepared`.
fn assert_refused_by_the_url_policy(sandbox: &Sandbox, dev: &Device<'_>, other: &Path) {
    write(&dev.repo, "a.txt", b"changed\n");
    let prepared = dev.prepare(&[]);
    let id = prepared.preview.handoff().clone();
    approve(&dev.ports(), &dev.repo, &id).expect("approve");
    let consent = check_consent(&dev.ports(), &dev.repo);
    assert!(
        matches!(consent, Err(HandoffError::RemoteRefused(_))),
        "{consent:?}"
    );
    confirm_public_remote(&dev.ports(), &id).expect("confirm");
    let result = publish(&dev.ports(), &dev.repo, &id);
    assert!(
        matches!(result, Err(HandoffError::RemoteRefused(_))),
        "{result:?}"
    );
    assert_eq!(
        remote_refs(sandbox, other),
        "",
        "the handoff reached a local-path URL"
    );
    assert_eq!(sent_state(dev), [(HandoffState::Prepared, None)]);
}

/// S6: "Remote URLs limited to `https`/`ssh`". `git push <remote>` pushes
/// to every push URL, so a local path in second place is refused too.
#[test]
fn probe_second_push_url_is_held_to_the_url_policy() {
    let sandbox = Sandbox::new("vp-pushurl");
    let fx = fixture(&sandbox);
    let other = sandbox.init_bare("other.git");
    sandbox.git(
        &fx.sender,
        &["config", "--add", "remote.origin.pushurl", &fx.ssh_url],
    );
    sandbox.git(
        &fx.sender,
        &[
            "config",
            "--add",
            "remote.origin.pushurl",
            other.to_str().unwrap(),
        ],
    );
    let dev = device(&sandbox, &fx.sender, "s", SystemTime::now());
    assert_refused_by_the_url_policy(&sandbox, &dev, &other);
}

/// Same with a second `remote.origin.url` and no push URL: a push goes to
/// every `url`.
#[test]
fn probe_second_remote_url_is_held_to_the_url_policy() {
    let sandbox = Sandbox::new("vp-url2");
    let fx = fixture(&sandbox);
    let other = sandbox.init_bare("other.git");
    sandbox.git(
        &fx.sender,
        &[
            "config",
            "--add",
            "remote.origin.url",
            other.to_str().unwrap(),
        ],
    );
    let dev = device(&sandbox, &fx.sender, "s", SystemTime::now());
    assert_refused_by_the_url_policy(&sandbox, &dev, &other);
}

/// S5 "the exact refspec is pushed, never forced", create-only: a managed
/// ref already on the remote at the base (an ancestor of the handoff
/// commit, which a plain push would fast-forward) is never moved; the
/// handoff ends `uncertain(remote-ref-elsewhere)`.
#[test]
fn probe_publish_never_moves_a_managed_ref_already_on_the_remote() {
    let sandbox = Sandbox::new("vp-create-only");
    let fx = fixture(&sandbox);
    let dev = device(&sandbox, &fx.sender, "s", SystemTime::now());
    write(&dev.repo, "a.txt", b"changed\n");
    let id = dev.prepare(&[]).preview.handoff().clone();
    approve(&dev.ports(), &dev.repo, &id).expect("approve");
    dev.consent();
    confirm_public_remote(&dev.ports(), &id).expect("confirm");
    let managed = ManagedRef::new(LogicalAgentId::new("agent-1").expect("agent"), id.clone());
    let base = sandbox.git(&fx.sender, &["rev-parse", "HEAD"]);
    sandbox.git(
        &fx.bare,
        &["update-ref", &managed.to_string(), base.as_str()],
    );

    let result = publish(&dev.ports(), &dev.repo, &id);

    assert_eq!(
        result,
        Err(HandoffError::Uncertain(UncertainReason::RemoteRefElsewhere))
    );
    assert_eq!(
        remote_refs(&sandbox, &fx.bare),
        format!("{managed} {base}"),
        "the pre-existing ref moved"
    );
    assert_eq!(
        sent_state(&dev),
        [(
            HandoffState::Uncertain,
            Some(UncertainReason::RemoteRefElsewhere)
        )]
    );
}

/// S8 plus the L15 cancel rule: a non-lease refusal of the remote delete
/// must not be recorded as a race; the claim stays retryable.
#[test]
fn probe_claim_with_a_non_lease_refusal() {
    let sandbox = Sandbox::new("vp-claim-deny");
    let fx = fixture(&sandbox);
    let sender = device(&sandbox, &fx.sender, "s", SystemTime::now());
    let published = sender.send(b"changed\n").expect("publish");
    let receiver = device(&sandbox, &fx.receiver, "r", SystemTime::now());
    receiver.consent();
    let before = checkout_state(&sandbox, &fx.receiver);
    receive_preview(&receiver.ports(), &receiver.repo, &published.managed_ref).expect("preview");
    std::fs::write(fx.marks.join("deny-deletes"), "").expect("deny");
    let request = ClaimRequest {
        repo: receiver.repo.clone(),
        managed_ref: published.managed_ref.clone(),
        worktree: None,
    };
    let first = claim(&receiver.ports(), request.clone());
    let listed = list_remote(&receiver.ports(), &receiver.repo).expect("list");
    eprintln!("claim under denyDeletes: {first:?}\nlisting: {listed:?}");
    std::fs::remove_file(fx.marks.join("deny-deletes")).expect("allow");
    let second = claim(&receiver.ports(), request);
    eprintln!("claim after the refusal is lifted: {second:?}");
    eprintln!("remote refs: {:?}", remote_refs(&sandbox, &fx.bare));
    assert_eq!(checkout_state(&sandbox, &fx.receiver), before);
    assert!(
        matches!(
            first,
            Err(HandoffError::PushRejected(RemoteRejection::Refused(_)))
        ),
        "a permission refusal was not reported as one: {first:?}"
    );
    assert!(second.is_ok(), "the claim is not retryable: {second:?}");
    assert_eq!(remote_refs(&sandbox, &fx.bare), "");
}

/// S8 / L15: the sender's cancel under a non-lease refusal records nothing
/// and can be retried.
#[test]
fn probe_cancel_with_a_non_lease_refusal_stays_retryable() {
    let sandbox = Sandbox::new("vp-cancel-deny");
    let fx = fixture(&sandbox);
    let sender = device(&sandbox, &fx.sender, "s", SystemTime::now());
    let published = sender.send(b"changed\n").expect("publish");
    let before = checkout_state(&sandbox, &fx.sender);
    std::fs::write(fx.marks.join("deny-deletes"), "").expect("deny");
    let first = cancel(&sender.ports(), &sender.repo, &published.handoff);
    assert!(
        matches!(
            first,
            Err(HandoffError::PushRejected(RemoteRejection::Refused(_)))
        ),
        "{first:?}"
    );
    assert_eq!(
        sent_state(&sender),
        [(HandoffState::PublishedUnverified, None)]
    );
    let local = published.managed_ref.to_string();
    assert_eq!(
        sandbox.git(&fx.sender, &["rev-parse", &local]),
        published.commit.to_string()
    );
    std::fs::remove_file(fx.marks.join("deny-deletes")).expect("allow");
    let second = cancel(&sender.ports(), &sender.repo, &published.handoff).expect("cancel");
    assert_eq!(
        (second.local_ref, second.remote_ref),
        (RefCleanup::Deleted, RefCleanup::Deleted)
    );
    assert_eq!(sent_state(&sender), [(HandoffState::Aborted, None)]);
    assert_eq!(remote_refs(&sandbox, &fx.bare), "");
    assert_eq!(checkout_state(&sandbox, &fx.sender), before);
}

/// S5, S8 with two push URLs (`git push <remote>` goes to each): a
/// publish the second URL refuses is not published, though the first took
/// it, and stays retryable; a cancel the second URL refuses is not
/// aborted, though the first deleted the ref. Retried once the refusal is
/// lifted, the publish goes through (the first URL is up to date) and the
/// cancel ends `aborted`, its remote ref reported not at the expected
/// commit, since the first URL no longer has it (finding I).
#[test]
fn probe_publish_and_cancel_wait_for_every_push_url() {
    use std::os::unix::fs::PermissionsExt as _;
    let sandbox = Sandbox::new("vp-push-urls");
    let fx = fixture(&sandbox);
    let second = sandbox.init_bare("second.git");
    let hook = second.join("hooks").join("pre-receive");
    std::fs::write(
        &hook,
        format!(
            "#!/bin/sh\ncat >/dev/null\n[ -e {m}/deny-second ] || exit 0\necho 'second remote refuses' >&2\nexit 1\n",
            m = fx.marks.display()
        ),
    )
    .expect("hook");
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let second_url = format!("ssh://example.invalid{}", second.display());
    for url in [&fx.ssh_url, &second_url] {
        sandbox.git(
            &fx.sender,
            &["config", "--add", "remote.origin.pushurl", url],
        );
    }
    let deny = fx.marks.join("deny-second");
    let dev = device(&sandbox, &fx.sender, "s", SystemTime::now());
    write(&dev.repo, "a.txt", b"changed\n");
    let id = dev.prepare(&[]).preview.handoff().clone();
    approve(&dev.ports(), &dev.repo, &id).expect("approve");
    dev.consent();
    confirm_public_remote(&dev.ports(), &id).expect("confirm");
    let managed = ManagedRef::new(LogicalAgentId::new("agent-1").expect("agent"), id.clone());

    std::fs::write(&deny, "").expect("deny");
    let refused = publish(&dev.ports(), &dev.repo, &id);
    assert!(
        matches!(
            refused,
            Err(HandoffError::PushRejected(RemoteRejection::Refused(_)))
        ),
        "{refused:?}"
    );
    assert_eq!(sent_state(&dev), [(HandoffState::PublicationPending, None)]);
    assert!(remote_refs(&sandbox, &fx.bare).starts_with(&managed.to_string()));
    assert_eq!(remote_refs(&sandbox, &second), "");

    std::fs::remove_file(&deny).expect("allow");
    let published = publish(&dev.ports(), &dev.repo, &id).expect("retried publish");
    let both = format!("{managed} {}", published.commit);
    assert_eq!(remote_refs(&sandbox, &fx.bare), both);
    assert_eq!(remote_refs(&sandbox, &second), both);
    assert_eq!(
        sent_state(&dev),
        [(HandoffState::PublishedUnverified, None)]
    );

    std::fs::write(&deny, "").expect("deny");
    let refused = cancel(&dev.ports(), &dev.repo, &id);
    assert!(
        matches!(
            refused,
            Err(HandoffError::PushRejected(RemoteRejection::Refused(_)))
        ),
        "{refused:?}"
    );
    assert_eq!(
        sent_state(&dev),
        [(HandoffState::PublishedUnverified, None)]
    );
    assert_eq!(remote_refs(&sandbox, &fx.bare), "");
    assert_eq!(remote_refs(&sandbox, &second), both);

    std::fs::remove_file(&deny).expect("allow");
    let cancelled = cancel(&dev.ports(), &dev.repo, &id).expect("retried cancel");
    assert_eq!(
        (cancelled.local_ref, cancelled.remote_ref),
        (RefCleanup::Deleted, RefCleanup::NotAtExpected)
    );
    assert_eq!(sent_state(&dev), [(HandoffState::Aborted, None)]);
    assert_eq!(remote_refs(&sandbox, &second), "");
}

/// S8: stale refs offered for cleanup; a refusal must not read as done.
#[test]
fn probe_cleanup_of_a_stale_ref() {
    let sandbox = Sandbox::new("vp-stale");
    let fx = fixture(&sandbox);
    let eight_days = SystemTime::now() - Duration::from_hours(8 * 24);
    let old = device(&sandbox, &fx.sender, "s", eight_days);
    let stale = old.send(b"old work\n").expect("publish old");
    let fresh_sender = device(&sandbox, &fx.sender, "s", SystemTime::now());
    let fresh = fresh_sender.send(b"new work\n").expect("publish fresh");
    let receiver = device(&sandbox, &fx.receiver, "r", SystemTime::now());
    receiver.consent();
    let listing = list_remote(&receiver.ports(), &receiver.repo).expect("list");
    let flags: Vec<(String, bool)> = listing
        .handoffs
        .iter()
        .map(|h| (h.managed_ref.to_string(), h.stale))
        .collect();
    eprintln!("listing: {flags:?}");
    assert_eq!(
        cleanup_stale(
            &receiver.ports(),
            &receiver.repo,
            &fresh.managed_ref,
            &fresh.commit
        ),
        Err(HandoffError::NotStale)
    );
    std::fs::write(fx.marks.join("deny-deletes"), "").expect("deny");
    let refused = cleanup_stale(
        &receiver.ports(),
        &receiver.repo,
        &stale.managed_ref,
        &stale.commit,
    );
    let still_there = remote_refs(&sandbox, &fx.bare).contains(&stale.managed_ref.to_string());
    eprintln!("cleanup under denyDeletes: {refused:?}; ref still on the remote: {still_there}");
    std::fs::remove_file(fx.marks.join("deny-deletes")).expect("allow");
    let wrong = cleanup_stale(
        &receiver.ports(),
        &receiver.repo,
        &stale.managed_ref,
        &fresh.commit,
    );
    assert_eq!(wrong, Ok(StaleCleanup::NotAtExpected));
    let done = cleanup_stale(
        &receiver.ports(),
        &receiver.repo,
        &stale.managed_ref,
        &stale.commit,
    );
    assert_eq!(done, Ok(StaleCleanup::Deleted));
    assert!(!remote_refs(&sandbox, &fx.bare).contains(&stale.managed_ref.to_string()));
    assert!(still_there, "the refused delete removed the ref");
    assert!(
        matches!(
            refused,
            Err(HandoffError::PushRejected(RemoteRejection::Refused(_)))
        ),
        "a permission refusal was reported as the ref having moved: {refused:?}"
    );
}

/// S6: consent once per remote, asked again when the configuration
/// changes: a new credential helper (local, global, through an include)
/// and an insteadOf rewrite.
#[test]
fn probe_consent_is_asked_again_when_the_configuration_changes() {
    let sandbox = Sandbox::new("vp-consent");
    let fx = fixture(&sandbox);
    let dev = device(&sandbox, &fx.sender, "s", SystemTime::now());
    let needed = |dev: &Device<'_>| {
        matches!(
            check_consent(&dev.ports(), &dev.repo).expect("check"),
            ConsentCheck::Needed(_)
        )
    };
    assert!(needed(&dev));
    dev.consent();
    assert!(!needed(&dev), "granted consent does not hold");
    // A credential helper added after consent, in the repository.
    sandbox.git(&fx.sender, &["config", "credential.helper", "store"]);
    assert!(needed(&dev), "a local credential.helper did not re-ask");
    let stale = match check_consent(&dev.ports(), &dev.repo).expect("check") {
        ConsentCheck::Needed(request) => request,
        ConsentCheck::Granted { .. } => unreachable!(),
    };
    dev.consent();
    // The configuration changes between showing and granting.
    sandbox.git(&fx.sender, &["config", "--unset", "credential.helper"]);
    assert!(matches!(
        grant_consent(&dev.ports(), &dev.repo, &stale.remote, &stale.digest),
        Err(HandoffError::ConsentChanged(_))
    ));
    dev.consent();
    // In the global configuration.
    std::fs::write(
        sandbox.home.join(".gitconfig"),
        "[credential]\n\thelper = cache\n",
    )
    .expect("global");
    assert!(needed(&dev), "a global credential.helper did not re-ask");
    dev.consent();
    // Through an include whose file changes after consent.
    std::fs::write(fx.sender.join(".git/extra.cfg"), "").expect("extra");
    sandbox.git(&fx.sender, &["config", "include.path", "extra.cfg"]);
    dev.consent();
    std::fs::write(
        fx.sender.join(".git/extra.cfg"),
        "[core]\n\tsshCommand = /bin/false\n",
    )
    .expect("extra");
    assert!(needed(&dev), "an included sshCommand did not re-ask");
    std::fs::write(fx.sender.join(".git/extra.cfg"), "").expect("extra");
    dev.consent();
    // ssh.variant changes how Git calls the SSH command.
    sandbox.git(&fx.sender, &["config", "ssh.variant", "ssh"]);
    assert!(needed(&dev), "an ssh.variant change did not re-ask");
    sandbox.git(&fx.sender, &["config", "ssh.variant", "simple"]);
    assert!(
        !needed(&dev),
        "the configuration consented to no longer holds"
    );
    // Publish refuses without consent for the current configuration, and
    // goes ahead once it is granted.
    sandbox.git(&fx.sender, &["config", "credential.helper", "store"]);
    write(&fx.sender, "a.txt", b"changed\n");
    let id = dev.prepare(&[]).preview.handoff().clone();
    approve(&dev.ports(), &dev.repo, &id).expect("approve");
    confirm_public_remote(&dev.ports(), &id).expect("confirm");
    let refused = publish(&dev.ports(), &dev.repo, &id);
    assert!(
        matches!(refused, Err(HandoffError::ConsentNeeded(_))),
        "{refused:?}"
    );
    dev.consent();
    publish(&dev.ports(), &dev.repo, &id).expect("publish after consent");
}

/// S2-S4: the preview's classes and blocks over a realistic worktree.
#[test]
#[allow(clippy::too_many_lines)] // One scenario, read top to bottom.
fn probe_preview_classes_and_blocks() {
    use omnifrons_domain::handoff::candidate::{ExclusionClass, PathBlockReason};
    let sandbox = Sandbox::new("vp-classes");
    let fx = fixture(&sandbox);
    let repo = &fx.sender;
    write(repo, "tracked.bin", b"\0\x01binary\n");
    write(repo, "config.txt", b"plain\n");
    sandbox.git(repo, &["add", "-A"]);
    sandbox.git(repo, &["commit", "-q", "-m", "more"]);
    sandbox.git(repo, &["push", "-q", "origin", "HEAD:main"]);
    sandbox.git(repo, &["fetch", "-q", "origin"]);
    let before = checkout_state(&sandbox, repo);
    // Tracked changes.
    // A 48-character token run: secret-shaped content, built at run time
    // so the source holds no credential-shaped literal.
    let token_line = format!("api_token = {}\n", "a1B2c3D4".repeat(6));
    write(repo, "config.txt", token_line.as_bytes());
    write(repo, "tracked.bin", b"\0\x02binary changed\n");
    std::fs::remove_file(repo.join("old.txt")).expect("rm");
    // Untracked.
    write(repo, ".env", b"NAME=value\n");
    write(repo, ".env.example", b"NAME=\n");
    write(repo, "keys/id_ed25519", b"not really\n");
    write(repo, "server.pem", b"not really\n");
    write(
        repo,
        "package-lock.json",
        b"{\"integrity\": \"sha512-z4PhNX7vuL3xVChQ1m2AB9Yg5AULVxXcg/SpIdNs6c5H0NE8XYXysP+DGNKHfuwvY7kxvUdBeoGlODJ6+SfaPg==\", \"resolved\": \"0123456789abcdef0123456789abcdef01234567\"}\n",
    );
    write(repo, "untracked.bin", b"\0\x00raw\n");
    write(repo, "big.txt", &vec![b'x'; 6 * 1024 * 1024]);
    write(repo, "debug.log", b"ignored\n");
    write(repo, ".omnifrons/outbox/run-1/out.txt", b"artifact\n");
    write(repo, "plain-unselected.txt", b"x\n");
    std::fs::create_dir_all(repo.join("nested")).expect("nested");
    sandbox.git(&repo.join("nested"), &["init", "-q"]);
    write(repo, "nested/file.txt", b"n\n");
    std::os::unix::fs::symlink("../../../etc/passwd", repo.join("escape-link")).expect("link");
    std::os::unix::fs::symlink("a.txt", repo.join("ok-link")).expect("link");
    let dev = device(&sandbox, repo, "s", SystemTime::now());
    let selected = [
        ".env",
        ".env.example",
        "keys/id_ed25519",
        "server.pem",
        "package-lock.json",
        "untracked.bin",
        "big.txt",
        "debug.log",
        ".omnifrons/outbox/run-1/out.txt",
        "nested",
        "escape-link",
        "ok-link",
    ];
    let prepared = dev.prepare(&selected);
    let preview = &prepared.preview;
    let exclusions: Vec<(String, ExclusionClass)> = preview
        .exclusions()
        .iter()
        .map(|e| (e.path.to_string(), e.class))
        .collect();
    let blocks: Vec<(String, Vec<PathBlockReason>)> = preview
        .path_blocks()
        .iter()
        .map(|b| (b.path.to_string(), b.reasons.clone()))
        .collect();
    let travels: Vec<String> = preview
        .manifest()
        .map(|m| m.entries().iter().map(|e| e.path().to_string()).collect())
        .unwrap_or_default();
    eprintln!("exclusions: {exclusions:#?}\nblocks: {blocks:#?}\ntravels: {travels:?}");
    eprintln!("repository blocks: {:?}", preview.repository_blocks());
    let blocked = |p: &str| blocks.iter().any(|(path, _)| path == p);
    let excluded = |p: &str| exclusions.iter().find(|(path, _)| path == p).map(|e| e.1);
    for path in [
        "config.txt",
        ".env",
        "keys/id_ed25519",
        "server.pem",
        "big.txt",
        "nested",
        "escape-link",
    ] {
        assert!(
            blocked(path) || blocked(&format!("{path}/")),
            "{path} is not blocked"
        );
    }
    assert_eq!(excluded("debug.log"), Some(ExclusionClass::Ignored));
    assert_eq!(
        excluded(".omnifrons/outbox/run-1/out.txt"),
        Some(ExclusionClass::Outbox)
    );
    assert_eq!(
        excluded("plain-unselected.txt"),
        Some(ExclusionClass::UntrackedNotSelected)
    );
    assert_eq!(
        excluded("tracked.bin"),
        Some(ExclusionClass::BinaryNotSelected)
    );
    assert!(!blocked("package-lock.json"), "a lockfile's digests block");
    assert!(!blocked(".env.example"));
    assert!(travels.contains(&"old.txt".to_owned()));
    assert!(travels.contains(&"ok-link".to_owned()));
    assert!(travels.contains(&"untracked.bin".to_owned()));
    let id = preview.handoff().clone();
    let refused = approve(&dev.ports(), &dev.repo, &id);
    assert!(
        matches!(refused, Err(HandoffError::NotApprovable(_))),
        "{refused:?}"
    );
    assert_eq!(checkout_state(&sandbox, repo), before);
}

/// S2: drift between prepare and approve needs a new approval; after
/// approval, publication carries the approved tree, not later bytes.
#[test]
fn probe_drift_and_the_approved_tree() {
    let sandbox = Sandbox::new("vp-drift");
    let fx = fixture(&sandbox);
    let dev = device(&sandbox, &fx.sender, "s", SystemTime::now());
    write(&fx.sender, "a.txt", b"first\n");
    let first = dev.prepare(&[]);
    write(&fx.sender, "a.txt", b"second\n");
    let drifted = approve(&dev.ports(), &dev.repo, first.preview.handoff());
    assert!(
        matches!(drifted, Err(HandoffError::Drift(_))),
        "{drifted:?}"
    );
    // Selecting an untracked file that appears after the preview is drift too.
    write(&fx.sender, "a.txt", b"approved\n");
    let prepared = dev.prepare(&["late.txt"]);
    write(&fx.sender, "late.txt", b"appeared later\n");
    let late = approve(&dev.ports(), &dev.repo, prepared.preview.handoff());
    eprintln!("approve after a selected file appeared: {late:?}");
    assert!(
        late.is_err(),
        "approval ignored a selected file that appeared later"
    );
    std::fs::remove_file(fx.sender.join("late.txt")).expect("rm");
    let prepared = dev.prepare(&[]);
    let id = prepared.preview.handoff().clone();
    approve(&dev.ports(), &dev.repo, &id).expect("approve");
    write(&fx.sender, "a.txt", b"after approval\n");
    dev.consent();
    confirm_public_remote(&dev.ports(), &id).expect("confirm");
    let published = publish(&dev.ports(), &dev.repo, &id).expect("publish");
    assert_eq!(
        sandbox.git(
            &fx.sender,
            &["show", &format!("{}:a.txt", published.commit)]
        ),
        "approved"
    );
}

/// S5/S10: an interrupted push keeps the local ref and manifest and is
/// resumed; a push whose answer was lost resumes to the same commit; a
/// remote ref at another commit ends `uncertain`, not published.
#[test]
fn probe_publish_interruptions() {
    let sandbox = Sandbox::with_timeouts(
        "vp-publish",
        Duration::from_secs(30),
        Duration::from_secs(5),
    );
    let fx = fixture(&sandbox);
    let dev = device(&sandbox, &fx.sender, "s", SystemTime::now());
    let before = checkout_state(&sandbox, &fx.sender);
    // 1. The push fails.
    std::fs::write(fx.marks.join("fail-push"), "").expect("mark");
    write(&fx.sender, "a.txt", b"one\n");
    let prepared = dev.prepare(&[]);
    let id = prepared.preview.handoff().clone();
    approve(&dev.ports(), &dev.repo, &id).expect("approve");
    dev.consent();
    confirm_public_remote(&dev.ports(), &id).expect("confirm");
    let failed = publish(&dev.ports(), &dev.repo, &id);
    eprintln!("publish with the push failing: {failed:?}");
    assert!(failed.is_err());
    assert_eq!(sent_state(&dev), [(HandoffState::PublicationPending, None)]);
    let managed = ManagedRef::new(LogicalAgentId::new("agent-1").unwrap(), id.clone()).to_string();
    let local = sandbox.git(&fx.sender, &["rev-parse", &managed]);
    assert_eq!(remote_refs(&sandbox, &fx.bare), "");
    std::fs::remove_file(fx.marks.join("fail-push")).expect("unmark");
    let resumed = publish(&dev.ports(), &dev.repo, &id).expect("resume");
    assert_eq!(resumed.commit.to_string(), local);
    assert_eq!(resumed.state, HandoffState::PublishedUnverified);
    // 2. The push lands but its answer is lost.
    std::fs::write(fx.marks.join("hang-after-push"), "").expect("mark");
    write(&fx.sender, "a.txt", b"two\n");
    let prepared = dev.prepare(&[]);
    let id2 = prepared.preview.handoff().clone();
    approve(&dev.ports(), &dev.repo, &id2).expect("approve");
    confirm_public_remote(&dev.ports(), &id2).expect("confirm");
    let lost = publish(&dev.ports(), &dev.repo, &id2);
    eprintln!("publish whose answer was lost: {lost:?}");
    assert!(lost.is_err(), "a lost answer was read as success");
    std::fs::remove_file(fx.marks.join("hang-after-push")).expect("unmark");
    let resumed = publish(&dev.ports(), &dev.repo, &id2).expect("resume after a lost answer");
    assert_eq!(resumed.state, HandoffState::PublishedUnverified);
    // 3. The remote ref already holds another commit.
    write(&fx.sender, "a.txt", b"three\n");
    let prepared = dev.prepare(&[]);
    let id3 = prepared.preview.handoff().clone();
    approve(&dev.ports(), &dev.repo, &id3).expect("approve");
    confirm_public_remote(&dev.ports(), &id3).expect("confirm");
    let managed3 =
        ManagedRef::new(LogicalAgentId::new("agent-1").unwrap(), id3.clone()).to_string();
    let orphan = sandbox.git(
        &fx.bare,
        &[
            "commit-tree",
            "-m",
            "squatter",
            &format!("{}^{{tree}}", resumed.commit),
        ],
    );
    sandbox.git(&fx.bare, &["update-ref", &managed3, &orphan]);
    let squatted = publish(&dev.ports(), &dev.repo, &id3);
    eprintln!("publish onto a squatted ref: {squatted:?}");
    assert_eq!(
        squatted,
        Err(HandoffError::Uncertain(UncertainReason::RemoteRefElsewhere))
    );
    assert_eq!(
        sandbox.git(&fx.bare, &["rev-parse", &managed3]),
        orphan,
        "forced"
    );
    let state3 = list_sent(&dev.ports(), &dev.repo)
        .expect("list")
        .into_iter()
        .find_map(|item| match item {
            SentItem::Ready(s) if s.handoff == id3 => Some((s.state, s.reason)),
            _ => None,
        });
    assert_eq!(
        state3,
        Some((
            HandoffState::Uncertain,
            Some(UncertainReason::RemoteRefElsewhere)
        ))
    );
    assert_eq!(checkout_state(&sandbox, &fx.sender), before);
}

/// S7: the receiver validates the fetched commit (HTP R4): a tampered
/// manifest, a wrong parent, a ref under another agent, and a project
/// whose roots differ are refused before anything is previewed.
#[test]
#[allow(clippy::too_many_lines)] // One scenario, read top to bottom.
fn probe_receiver_validation() {
    let sandbox = Sandbox::new("vp-validate");
    let fx = fixture(&sandbox);
    let sender = device(&sandbox, &fx.sender, "s", SystemTime::now());
    write(&fx.sender, "new.txt", b"new\n");
    write(&fx.sender, "a.txt", b"changed\n");
    let prepared = sender.prepare(&["new.txt"]);
    let id = prepared.preview.handoff().clone();
    approve(&sender.ports(), &sender.repo, &id).expect("approve");
    sender.consent();
    confirm_public_remote(&sender.ports(), &id).expect("confirm");
    let published = publish(&sender.ports(), &sender.repo, &id).expect("publish");
    let commit = published.commit.to_string();
    let name = published.managed_ref.to_string();
    let raw = sandbox
        .try_git(&fx.bare, &["cat-file", "commit", &commit])
        .stdout;
    let raw = String::from_utf8(raw).expect("utf-8");
    let message = raw.split_once("\n\n").expect("body").1.to_owned();
    let tree = sandbox.git(&fx.bare, &["rev-parse", &format!("{commit}^{{tree}}")]);
    let base = sandbox.git(&fx.bare, &["rev-parse", &format!("{commit}^")]);
    let receiver = device(&sandbox, &fx.receiver, "r", SystemTime::now());
    receiver.consent();
    let before = checkout_state(&sandbox, &fx.receiver);
    let local_copy = format!("refs/omnifrons/received/agent-1/{id}");
    let forge = |label: &str, text: &str, parent: Option<&str>| {
        let msg = sandbox.path(&format!("msg-{label}"));
        std::fs::write(&msg, text).expect("msg");
        let mut args = vec!["commit-tree".to_owned(), tree.clone()];
        if let Some(parent) = parent {
            args.extend(["-p".to_owned(), parent.to_owned()]);
        }
        args.extend(["-F".to_owned(), msg.to_str().unwrap().to_owned()]);
        let forged = sandbox.git(&fx.bare, &args);
        sandbox.git(&fx.bare, &["update-ref", &name, &forged]);
        let _ = sandbox.try_git(&fx.receiver, &["update-ref", "-d", &local_copy]);
        let result = receive_preview(&receiver.ports(), &receiver.repo, &published.managed_ref);
        eprintln!("{label}: {result:?}");
        // The preview records nothing for a refused commit, so each forge
        // starts afresh.
        result
    };
    eprintln!("message:\n{message}");
    // A size changed (same length) and an origin flipped (lengths refit).
    let resized = message.replacen(" 4 text new.txt", " 5 text new.txt", 1);
    assert_ne!(resized, message);
    let r0 = forge("size changed", &resized, Some(&base));
    assert!(matches!(r0, Err(HandoffError::Invalid(_))), "{r0:?}");
    let flipped = reframe(&message, "added untracked ", "added tracked ");
    let r1 = forge("origin flipped", &flipped, Some(&base));
    assert!(matches!(r1, Err(HandoffError::Invalid(_))), "{r1:?}");
    let r2 = forge("no parent", &message, None);
    assert!(matches!(r2, Err(HandoffError::Invalid(_))), "{r2:?}");
    // A different tree with the original message.
    let other_tree = sandbox.git(&fx.bare, &["rev-parse", &format!("{base}^{{tree}}")]);
    let msg = sandbox.path("msg-tree");
    std::fs::write(&msg, &message).expect("msg");
    let forged = sandbox.git(
        &fx.bare,
        &[
            "commit-tree",
            &other_tree,
            "-p",
            &base,
            "-F",
            msg.to_str().unwrap(),
        ],
    );
    sandbox.git(&fx.bare, &["update-ref", &name, &forged]);
    let _ = sandbox.try_git(&fx.receiver, &["update-ref", "-d", &local_copy]);
    let r3 = receive_preview(&receiver.ports(), &receiver.repo, &published.managed_ref);
    eprintln!("other tree: {r3:?}");
    assert!(matches!(r3, Err(HandoffError::Invalid(_))), "{r3:?}");
    // The real commit, moved under another agent's ref name.
    sandbox.git(&fx.bare, &["update-ref", &name, &commit]);
    let other_agent = ManagedRef::new(LogicalAgentId::new("agent-2").unwrap(), id.clone());
    sandbox.git(&fx.bare, &["update-ref", &other_agent.to_string(), &commit]);
    let r4 = receive_preview(&receiver.ports(), &receiver.repo, &other_agent);
    eprintln!("another agent's ref: {r4:?}");
    assert!(matches!(r4, Err(HandoffError::Invalid(_))), "{r4:?}");
    // The genuine one still previews once the stale local copy is gone;
    // with it in place the corrected ref reads as moved.
    let stuck = receive_preview(&receiver.ports(), &receiver.repo, &published.managed_ref);
    eprintln!("genuine ref after a refused forgery, local copy kept: {stuck:?}");
    let _ = sandbox.try_git(&fx.receiver, &["update-ref", "-d", &local_copy]);
    let ok = receive_preview(&receiver.ports(), &receiver.repo, &published.managed_ref);
    assert!(ok.is_ok(), "{ok:?}");
    // Claim paths: inside the repository, relative.
    let inside = ClaimRequest {
        repo: receiver.repo.clone(),
        managed_ref: published.managed_ref.clone(),
        worktree: Some(receiver.repo.join("sub")),
    };
    assert_eq!(
        claim(&receiver.ports(), inside),
        Err(HandoffError::WorktreePathRefused)
    );
    let relative = ClaimRequest {
        repo: receiver.repo.clone(),
        managed_ref: published.managed_ref.clone(),
        worktree: Some(PathBuf::from("relative/dir")),
    };
    assert_eq!(
        claim(&receiver.ports(), relative),
        Err(HandoffError::WorktreePathRefused)
    );
    assert_eq!(checkout_state(&sandbox, &fx.receiver), before);
    // A receiver of another project (different root commit) is refused.
    let stranger = sandbox.init_repo("stranger", &[("z.txt", b"z\n")]);
    sandbox.git(&stranger, &["remote", "add", "origin", &fx.ssh_url]);
    let ssh = sandbox.path("fake-ssh.sh");
    sandbox.git(
        &stranger,
        &["config", "core.sshCommand", ssh.to_str().unwrap()],
    );
    sandbox.git(&stranger, &["config", "ssh.variant", "simple"]);
    sandbox.git(&stranger, &["fetch", "-q", "origin"]);
    sandbox.git(
        &stranger,
        &["branch", "-q", "--set-upstream-to", "origin/main"],
    );
    let stranger = device(&sandbox, &canonical(&stranger), "x", SystemTime::now());
    stranger.consent();
    let r5 = receive_preview(&stranger.ports(), &stranger.repo, &published.managed_ref);
    eprintln!("another project: {r5:?}");
    assert_eq!(r5, Err(HandoffError::ProjectMismatch));
}

/// No hook, fsmonitor or filter command runs on either side.
#[test]
fn probe_no_hook_or_filter_runs() {
    use std::os::unix::fs::PermissionsExt as _;
    let sandbox = Sandbox::new("vp-hooks");
    let fx = fixture(&sandbox);
    let script = |name: &str| {
        let path = sandbox.path(&format!("bin-{name}.sh"));
        std::fs::write(
            &path,
            format!("#!/bin/sh\ntouch {}/{name}\ncat\n", fx.marks.display()),
        )
        .expect("script");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        path
    };
    for repo in [&fx.sender, &fx.receiver] {
        let hooks = repo.join(".git/hooks");
        for hook in [
            "pre-push",
            "reference-transaction",
            "post-checkout",
            "pre-commit",
            "post-commit",
            "post-index-change",
            "pre-auto-gc",
        ] {
            let path = hooks.join(hook);
            std::fs::write(
                &path,
                format!("#!/bin/sh\ntouch {}/hook-{hook}\n", fx.marks.display()),
            )
            .expect("hook");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("chmod");
        }
    }
    let smudge = script("smudge");
    let clean = script("clean");
    for repo in [&fx.sender, &fx.receiver] {
        sandbox.git(
            repo,
            &["config", "filter.evil.smudge", smudge.to_str().unwrap()],
        );
        sandbox.git(
            repo,
            &["config", "filter.evil.clean", clean.to_str().unwrap()],
        );
        sandbox.git(repo, &["config", "filter.evil.required", "true"]);
    }
    // The receiver's checkout of every file goes through `evil`.
    std::fs::create_dir_all(fx.receiver.join(".git/info")).expect("info");
    std::fs::write(fx.receiver.join(".git/info/attributes"), "* filter=evil\n").expect("attrs");
    let sender = device(&sandbox, &fx.sender, "s", SystemTime::now());
    let published = sender.send(b"changed\n").expect("publish");
    let receiver = device(&sandbox, &fx.receiver, "r", SystemTime::now());
    receiver.consent();
    receive_preview(&receiver.ports(), &receiver.repo, &published.managed_ref).expect("preview");
    let claimed = claim(
        &receiver.ports(),
        ClaimRequest {
            repo: receiver.repo.clone(),
            managed_ref: published.managed_ref.clone(),
            worktree: None,
        },
    );
    eprintln!("claim: {claimed:?}");
    let marks: Vec<String> = std::fs::read_dir(&fx.marks)
        .expect("marks")
        .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(marks, Vec::<String>::new(), "commands ran");
    let claimed = claimed.expect("claim");
    assert_eq!(
        std::fs::read(claimed.worktree.join("a.txt")).expect("a.txt"),
        b"changed\n"
    );
}

/// `message` with `from` replaced by `to`, the enclosing `entry=` and
/// `manifest=` byte lengths refitted.
fn reframe(message: &str, from: &str, to: &str) -> String {
    let at = message.find(from).expect("tamper target");
    let length = |text: &str| i64::try_from(text.len()).expect("length");
    let delta = length(to) - length(from);
    let mut out = message.to_owned();
    for key in ["entry=", "manifest="] {
        let start = out[..at].rfind(key).expect(key) + key.len();
        let colon = start + out[start..].find(':').expect("colon");
        let n: i64 = out[start..colon].parse().expect("length");
        out.replace_range(start..colon, &(n + delta).to_string());
    }
    let at = out.find(from).expect("tamper target");
    out.replace_range(at..at + from.len(), to);
    out
}

/// S2/S4/S5 preconditions: a live harness, no upstream, a detached
/// `HEAD`, a merge with a conflicted index, LFS and other filters, and a
/// dirty submodule.
#[test]
#[allow(clippy::too_many_lines)] // One scenario, read top to bottom.
fn probe_preconditions_and_repository_blocks() {
    use omnifrons_domain::handoff::candidate::{PathBlockReason, RepositoryBlock};
    use omnifrons_domain::outbox::RunId;
    let sandbox = Sandbox::new("vp-pre");
    let fx = fixture(&sandbox);
    let dev = device(&sandbox, &fx.sender, "s", SystemTime::now());
    // A live harness.
    let live = prepare(
        &dev.ports(),
        PrepareRequest {
            repo: dev.repo.clone(),
            agent: LogicalAgentId::new("agent-1").unwrap(),
            harness: HarnessRun {
                run: Some(RunId::new("run-1").expect("run")),
                terminal: None,
                adapter: None,
            },
            outbox: OutboxPath::default_path(),
            selected: Vec::new(),
            memory: omnifrons_domain::handoff::vector::MemoryPlane::NotObserved,
        },
    );
    assert!(
        matches!(live, Err(HandoffError::HarnessActive(_))),
        "{live:?}"
    );
    // No upstream.
    sandbox.git(&fx.sender, &["branch", "--unset-upstream"]);
    write(&fx.sender, "a.txt", b"x\n");
    let p = dev.prepare(&[]);
    eprintln!("no upstream: {:?}", p.preview.repository_blocks());
    assert!(
        p.preview
            .repository_blocks()
            .contains(&RepositoryBlock::NoUpstream)
    );
    assert!(approve(&dev.ports(), &dev.repo, p.preview.handoff()).is_err());
    assert_eq!(
        check_consent(&dev.ports(), &dev.repo),
        Err(HandoffError::NoUpstream)
    );
    sandbox.git(
        &fx.sender,
        &["branch", "-q", "--set-upstream-to", "origin/main"],
    );
    // A detached HEAD.
    sandbox.git(&fx.sender, &["checkout", "-q", "--detach"]);
    let p = dev.prepare(&[]);
    eprintln!("detached: {:?}", p.preview.repository_blocks());
    assert!(p.preview.is_blocked());
    sandbox.git(&fx.sender, &["checkout", "-q", "main"]);
    // A merge stopped on a conflict.
    sandbox.git(&fx.sender, &["checkout", "-q", "--", "a.txt"]);
    sandbox.git(&fx.sender, &["checkout", "-q", "-b", "side"]);
    write(&fx.sender, "a.txt", b"side\n");
    sandbox.git(&fx.sender, &["commit", "-q", "-am", "side"]);
    sandbox.git(&fx.sender, &["checkout", "-q", "main"]);
    write(&fx.sender, "a.txt", b"main\n");
    sandbox.git(&fx.sender, &["commit", "-q", "-am", "main"]);
    let _ = sandbox.try_git(&fx.sender, &["merge", "-q", "side"]);
    let p = dev.prepare(&[]);
    eprintln!("merge: {:?}", p.preview.repository_blocks());
    assert!(
        p.preview
            .repository_blocks()
            .iter()
            .any(|b| matches!(b, RepositoryBlock::Divergent(_)))
    );
    assert!(approve(&dev.ports(), &dev.repo, p.preview.handoff()).is_err());
    sandbox.git(&fx.sender, &["merge", "--abort"]);
    // LFS and a custom filter on changed paths.
    write(
        &fx.sender,
        ".gitattributes",
        b"*.dat filter=lfs\n*.cfg filter=custom\n",
    );
    write(&fx.sender, "x.dat", b"version https://git-lfs.github.com/spec/v1\noid sha256:4d7a214614ab2935c943f9e0ff69d22eadbb8f32b1258daaa5e2ca24d17e2393\nsize 12345\n");
    write(&fx.sender, "y.cfg", b"plain\n");
    sandbox.git(&fx.sender, &["config", "filter.custom.clean", "cat"]);
    let p = dev.prepare(&["x.dat", "y.cfg", ".gitattributes"]);
    let blocks: Vec<(String, Vec<PathBlockReason>)> = p
        .preview
        .path_blocks()
        .iter()
        .map(|b| (b.path.to_string(), b.reasons.clone()))
        .collect();
    eprintln!("filters: {blocks:?}");
    assert!(
        blocks
            .iter()
            .any(|(p, r)| p == "x.dat" && r.contains(&PathBlockReason::LfsPointer))
    );
    assert!(
        blocks
            .iter()
            .any(|(p, r)| p == "y.cfg" && r.contains(&PathBlockReason::Filter))
    );
    for f in [".gitattributes", "x.dat", "y.cfg"] {
        std::fs::remove_file(fx.sender.join(f)).expect("rm");
    }
    // A dirty submodule (pointer unchanged).
    let sub = sandbox.init_repo("sub-origin", &[("s.txt", b"s\n")]);
    sandbox.git(
        &fx.sender,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            sub.to_str().unwrap(),
            "sub",
        ],
    );
    sandbox.git(&fx.sender, &["commit", "-q", "-m", "add sub"]);
    write(&fx.sender.join("sub"), "s.txt", b"dirty\n");
    let p = dev.prepare(&[]);
    let blocks: Vec<(String, Vec<PathBlockReason>)> = p
        .preview
        .path_blocks()
        .iter()
        .map(|b| (b.path.to_string(), b.reasons.clone()))
        .collect();
    eprintln!(
        "dirty submodule: {blocks:?}; exclusions {:?}",
        p.preview.exclusions()
    );
    assert!(
        blocks
            .iter()
            .any(|(p, r)| p == "sub" && r.contains(&PathBlockReason::DirtySubmodule))
    );
}

/// S6: a `pushInsteadOf` rewrite to plain http is refused before Git
/// reaches the remote, and nothing is recorded as published.
#[test]
fn probe_push_insteadof_to_http_is_refused() {
    let sandbox = Sandbox::new("vp-insteadof");
    let fx = fixture(&sandbox);
    sandbox.git(
        &fx.sender,
        &[
            "config",
            "url.http://mirror.invalid/.pushInsteadOf",
            "ssh://example.invalid/",
        ],
    );
    let dev = device(&sandbox, &fx.sender, "s", SystemTime::now());
    write(&fx.sender, "a.txt", b"changed\n");
    let prepared = dev.prepare(&[]);
    let id = prepared.preview.handoff().clone();
    approve(&dev.ports(), &dev.repo, &id).expect("approve");
    let consent = check_consent(&dev.ports(), &dev.repo);
    eprintln!("consent with pushInsteadOf http: {consent:?}");
    assert!(
        matches!(consent, Err(HandoffError::RemoteRefused(_))),
        "{consent:?}"
    );
    let _ = confirm_public_remote(&dev.ports(), &id);
    let result = publish(&dev.ports(), &dev.repo, &id);
    assert!(
        matches!(result, Err(HandoffError::RemoteRefused(_))),
        "{result:?}"
    );
    assert_eq!(sent_state(&dev), [(HandoffState::Prepared, None)]);
}
