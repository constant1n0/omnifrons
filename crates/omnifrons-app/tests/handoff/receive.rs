//! S7-S10 on the receiver: fetch the exact ref into a private namespace,
//! validate it (envelope, parent, manifest recomputed from base..commit,
//! project roots) and preview it without touching the checkout; claim it
//! into a new detached worktree, delete the remote ref under a lease and
//! record `claimed`; resume an interrupted claim; list and clean up.

use std::path::{Path, PathBuf};

use omnifrons_app::handoff::record::{ReceivedRecord, UncertainReason};
use omnifrons_app::handoff::store::{Role, Terminal};
use omnifrons_app::handoff::{
    ClaimRequest, ClaimedItem, HandoffError, HandoffStore, HandoffStoreError, InvalidHandoff,
    RemoteRejection, ResumeRefusal, StaleCleanup, UnreadableReason, claim, cleanup_stale,
    discard_unreadable, list_claimed, list_remote, publish, receive_preview,
};
use omnifrons_domain::handoff::ids::{GitObjectId, HandoffId, ManagedRef, ProjectIdentity};
use omnifrons_domain::handoff::state::HandoffState;

use omnifrons_app::content_hasher::ContentHasher;
use omnifrons_app::contract::publication::FakeHasher;
use omnifrons_app::handoff::git_port::TreeFile;
use omnifrons_app::handoff::message::{self, MessageError};
use omnifrons_domain::handoff::envelope::EnvelopeFields;
use omnifrons_domain::handoff::ids::ManifestDigest;
use omnifrons_domain::handoff::manifest::{
    Change, Content, FileMode, Manifest, ManifestEntry, ManifestError, Origin,
};

use crate::support::{
    DAY, Device, FakeGit, NOW, When, World, absolute, agent, consent, oid, path, ready, sent,
};

/// A sender with a published handoff, and a receiving clone of the same
/// project (its `HEAD` at the sender's base) with consent for `origin`.
struct Pair {
    sender: Device,
    receiver: Device,
    id: HandoffId,
    commit: GitObjectId,
}

impl Pair {
    fn new() -> Self {
        Self::prepared_at(NOW)
    }

    fn prepared_at(unix_seconds: u64) -> Self {
        Self::with_receiver_at(unix_seconds, &absolute("/work/receiver"))
    }

    /// A pair whose receiving repository's root is `receiver`.
    fn with_receiver_at(unix_seconds: u64, receiver: &Path) -> Self {
        let world = World::new();
        let git = FakeGit::new(
            &world,
            &absolute("/work/sender"),
            &[("a.txt", b"a\n"), ("old.txt", b"o\n")],
        );
        let receiver = Device::new(FakeGit::clone_of(&git, receiver));
        let sender = Device::at(git, unix_seconds);
        sender.git.write("a.txt", b"changed\n");
        sender.git.remove("old.txt");
        sender.git.write("new.txt", b"new\n");
        let id = ready(&sender, &["new.txt"]);
        let commit = publish(&sender.ports(), sender.repo(), &id)
            .expect("publish")
            .commit;
        consent(&receiver);
        Self {
            sender,
            receiver,
            id,
            commit,
        }
    }

    fn managed(&self) -> ManagedRef {
        ManagedRef::new(agent(), self.id.clone())
    }

    fn claim_request(&self) -> ClaimRequest {
        ClaimRequest {
            repo: self.receiver.repo().to_owned(),
            managed_ref: self.managed(),
            worktree: None,
        }
    }

    fn on_remote(&self) -> Option<GitObjectId> {
        self.sender
            .git
            .world
            .remote
            .borrow()
            .get(&self.managed().to_string())
            .cloned()
    }
}

fn received_ref(pair: &Pair) -> String {
    format!("refs/omnifrons/received/agent-1/{}", pair.id)
}

/// The receiver's stored record of the pair's handoff.
fn received(pair: &Pair) -> ReceivedRecord {
    let records = pair.receiver.store.records.borrow();
    let text = records
        .get(&("received", pair.id.clone()))
        .expect("received record");
    ReceivedRecord::decode(text).expect("decode")
}

#[test]
fn the_receiver_previews_a_validated_handoff_without_touching_its_checkout() {
    let pair = Pair::new();
    let head = pair.receiver.git.head.borrow().clone();
    let worktree = pair.receiver.git.worktree.borrow().clone();

    let preview = receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    )
    .expect("preview");

    let record = sent(&pair.sender, &pair.id);
    assert_eq!(preview.handoff, pair.id);
    assert_eq!(preview.agent, agent());
    assert_eq!(preview.commit, pair.commit);
    assert_eq!(&preview.base, record.binding.base());
    assert_eq!(preview.project, record.project);
    assert_eq!(&preview.manifest_digest, record.binding.manifest());
    assert_eq!(preview.manifest, record.manifest);
    assert_eq!(preview.remote, "origin");
    assert_eq!(preview.remote_url, "https://example.invalid/project.git");
    assert_eq!(preview.state, HandoffState::PublishedUnverified);
    // Only the private namespace changed.
    assert_eq!(*pair.receiver.git.head.borrow(), head);
    assert_eq!(*pair.receiver.git.worktree.borrow(), worktree);
    let refs: Vec<String> = pair.receiver.git.refs.borrow().keys().cloned().collect();
    assert_eq!(refs, [received_ref(&pair)]);
    assert!(pair.receiver.git.worktrees.borrow().is_empty());
    // A second preview is the same.
    let again = receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    );
    assert_eq!(again, Ok(preview));
}

#[test]
fn a_handoff_whose_manifest_does_not_match_its_commit_is_refused() {
    let pair = Pair::new();
    let world = &pair.sender.git.world;
    let facts = world.commits.borrow()[&pair.commit].clone();
    // The same message on another tree: the manifest no longer describes it.
    let base = facts.parents[0].clone();
    let other_tree = world
        .files(&base)
        .map(|files| world.tree(files))
        .expect("tree");
    let forged = world.commit(&other_tree, &[base], &facts.message);
    world
        .remote
        .borrow_mut()
        .insert(pair.managed().to_string(), forged);
    let error = receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    );
    assert_eq!(
        error,
        Err(HandoffError::Invalid(InvalidHandoff::TreeMismatch))
    );
    assert!(
        pair.receiver.store.records.borrow().is_empty(),
        "nothing recorded"
    );
}

#[test]
fn a_handoff_of_another_project_is_refused() {
    let pair = Pair::new();
    let stranger = Device::new(FakeGit::new(
        &pair.sender.git.world,
        &absolute("/work/stranger"),
        &[("z", b"z")],
    ));
    consent(&stranger);
    let error = receive_preview(&stranger.ports(), stranger.repo(), &pair.managed());
    assert_eq!(error, Err(HandoffError::ProjectMismatch));
}

#[test]
fn a_ref_missing_from_the_remote_is_reported() {
    let pair = Pair::new();
    let missing = ManagedRef::new(agent(), HandoffId::new(NOW, [9; 8]).expect("id"));
    let error = receive_preview(&pair.receiver.ports(), pair.receiver.repo(), &missing);
    assert_eq!(error, Err(HandoffError::NotOnRemote));
}

#[test]
fn a_manifest_that_lies_about_the_change_is_refused() {
    use omnifrons_app::content_hasher::ContentHasher as _;
    use omnifrons_app::contract::publication::FakeHasher;
    use omnifrons_app::handoff::message;
    use omnifrons_domain::handoff::envelope::EnvelopeFields;
    use omnifrons_domain::handoff::ids::ManifestDigest;
    use omnifrons_domain::handoff::manifest::Manifest;

    let pair = Pair::new();
    let world = &pair.sender.git.world;
    let facts = world.commits.borrow()[&pair.commit].clone();
    let decoded = message::decode(&facts.message, &pair.commit).expect("decode");
    // Drop one entry and re-sign nothing: the digest matches the lie.
    let mut entries = decoded.manifest.entries().to_vec();
    entries.pop();
    let lie = Manifest::new(decoded.manifest.base().clone(), facts.tree.clone(), entries)
        .expect("manifest");
    let fields = EnvelopeFields {
        manifest: ManifestDigest::from_sha256(FakeHasher.sha256(&lie.canonical_bytes())),
        ..decoded.envelope.fields().clone()
    };
    let text = message::encode(fields, &lie).expect("message");
    let forged = world.commit(&facts.tree, &facts.parents, &text);
    world
        .remote
        .borrow_mut()
        .insert(pair.managed().to_string(), forged);
    let error = receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    );
    assert_eq!(
        error,
        Err(HandoffError::Invalid(InvalidHandoff::ManifestMismatch))
    );
}

/// A commit on top of `parent` whose message is not a handoff's, so a
/// preview refuses it after the fetch moved the received ref there.
fn forged_on(pair: &Pair, parent: &GitObjectId) -> GitObjectId {
    let world = &pair.sender.git.world;
    let tree = world.commits.borrow()[parent].tree.clone();
    world.commit(&tree, std::slice::from_ref(parent), "not a handoff")
}

#[test]
fn a_refused_first_preview_leaves_no_received_ref_and_a_corrected_one_succeeds() {
    let pair = Pair::new();
    let world = &pair.sender.git.world;
    let genuine = pair.commit.clone();
    let facts = world.commits.borrow()[&genuine].clone();
    let forged = world.commit(&facts.tree, &facts.parents, "not a handoff");
    world
        .remote
        .borrow_mut()
        .insert(pair.managed().to_string(), forged);

    let refused = receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    );
    assert!(
        matches!(refused, Err(HandoffError::Invalid(_))),
        "{refused:?}"
    );
    assert!(
        !pair
            .receiver
            .git
            .refs
            .borrow()
            .contains_key(&received_ref(&pair)),
        "the forged commit stays under no received ref"
    );
    assert!(pair.receiver.store.records.borrow().is_empty());

    world
        .remote
        .borrow_mut()
        .insert(pair.managed().to_string(), genuine.clone());
    let preview = receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    )
    .expect("the corrected remote ref previews");
    assert_eq!(preview.commit, genuine);
    assert_eq!(
        pair.receiver.git.refs.borrow().get(&received_ref(&pair)),
        Some(&genuine)
    );
}

#[test]
fn a_refused_update_puts_the_received_ref_back_at_the_earlier_commit() {
    let pair = Pair::new();
    receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    )
    .expect("preview");
    let record_before = received(&pair);
    let forged = forged_on(&pair, &pair.commit);
    pair.sender
        .git
        .world
        .remote
        .borrow_mut()
        .insert(pair.managed().to_string(), forged);

    let refused = receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    );
    assert!(
        matches!(refused, Err(HandoffError::Invalid(_))),
        "{refused:?}"
    );
    assert_eq!(
        pair.receiver.git.refs.borrow().get(&received_ref(&pair)),
        Some(&pair.commit),
        "the ref is back at the earlier valid commit"
    );
    assert_eq!(received(&pair), record_before, "the record is unchanged");
}

#[test]
fn the_received_ref_goes_back_in_one_move_never_through_a_create() {
    let pair = Pair::new();
    receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    )
    .expect("preview");
    let forged = forged_on(&pair, &pair.commit);
    pair.sender
        .git
        .world
        .remote
        .borrow_mut()
        .insert(pair.managed().to_string(), forged);
    // A delete followed by a create would lose the ref here.
    pair.receiver.git.fail_once("create_ref", When::Before);

    let refused = receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    );
    assert!(
        matches!(refused, Err(HandoffError::Invalid(_))),
        "{refused:?}"
    );
    assert_eq!(
        pair.receiver.git.refs.borrow().get(&received_ref(&pair)),
        Some(&pair.commit),
        "the ref is back at the earlier valid commit"
    );
}

/// A preview of a forged remote ref, refused; `failing` makes that Git
/// call fail while the received ref is put back. With `previous`, the ref
/// held a valid commit before (so the restore is a move); without, it did
/// not exist (so the restore is a delete). Returns the refusal and the
/// received ref afterwards.
fn refused_preview(
    previous: bool,
    failing: Option<&'static str>,
) -> (Result<(), HandoffError>, Option<GitObjectId>, GitObjectId) {
    let pair = Pair::new();
    if previous {
        receive_preview(
            &pair.receiver.ports(),
            pair.receiver.repo(),
            &pair.managed(),
        )
        .expect("preview");
    }
    let forged = forged_on(&pair, &pair.commit);
    pair.sender
        .git
        .world
        .remote
        .borrow_mut()
        .insert(pair.managed().to_string(), forged.clone());
    if let Some(operation) = failing {
        pair.receiver.git.fail_once(operation, When::Before);
    }
    let refused = receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    )
    .map(|_| ());
    let after = pair
        .receiver
        .git
        .refs
        .borrow()
        .get(&received_ref(&pair))
        .cloned();
    (refused, after, forged)
}

#[test]
fn a_failed_move_back_still_returns_the_original_refusal() {
    let (control, restored, _) = refused_preview(true, None);
    assert!(
        matches!(control, Err(HandoffError::Invalid(_))),
        "{control:?}"
    );
    assert!(restored.is_some(), "the control put the ref back");

    let (refused, after, forged) = refused_preview(true, Some("move_ref"));

    assert_eq!(refused, control, "the same refusal, not the Git failure");
    assert_eq!(after, Some(forged), "the ref could not be moved back");
}

#[test]
fn a_failed_delete_still_returns_the_original_refusal() {
    let (control, restored, _) = refused_preview(false, None);
    assert!(
        matches!(control, Err(HandoffError::Invalid(_))),
        "{control:?}"
    );
    assert_eq!(restored, None, "the control deleted the ref");

    let (refused, after, forged) = refused_preview(false, Some("delete_ref"));

    assert_eq!(refused, control, "the same refusal, not the Git failure");
    assert_eq!(after, Some(forged), "the ref could not be deleted");
}

#[test]
fn a_successful_preview_leaves_the_received_ref_at_the_fetched_commit() {
    let pair = Pair::new();
    let preview = receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    )
    .expect("preview");
    assert_eq!(
        pair.receiver.git.refs.borrow().get(&received_ref(&pair)),
        Some(&preview.commit)
    );
    assert_eq!(received(&pair).commit, preview.commit);
}

/// Publish on `pair`'s remote, in place of its handoff, a commit of
/// `tree` whose message carries `manifest` (its digest made to match).
fn forge(pair: &Pair, tree: &GitObjectId, manifest: &Manifest) {
    let world = &pair.sender.git.world;
    let facts = world.commits.borrow()[&pair.commit].clone();
    let decoded = message::decode(&facts.message, &pair.commit).expect("decode");
    let fields = EnvelopeFields {
        manifest: ManifestDigest::from_sha256(FakeHasher.sha256(&manifest.canonical_bytes())),
        ..decoded.envelope.fields().clone()
    };
    let text = message::encode(fields, manifest).expect("message");
    let forged = world.commit(tree, &facts.parents, &text);
    world
        .remote
        .borrow_mut()
        .insert(pair.managed().to_string(), forged);
}

/// A receiver validates at most 10,000 files and 256 MiB per preview: a
/// manifest listing more is refused before any blob is read, and a commit
/// whose tree changes more files than its manifest admits is refused at
/// the budget, without one read past it.
#[test]
fn a_handoff_over_the_validation_budget_is_refused_without_reading_past_it() {
    let budget = Manifest::MAX_VALIDATED_FILES;
    let over = Err(HandoffError::Invalid(InvalidHandoff::Message(
        MessageError::Manifest(ManifestError::OverValidationBudget),
    )));

    let pair = Pair::new();
    let world = &pair.sender.git.world;
    let facts = world.commits.borrow()[&pair.commit].clone();
    let base = facts.parents[0].clone();
    let blob = world.blob(b"x");
    let many: Vec<ManifestEntry> = (0..=budget)
        .map(|n| {
            let content = Content {
                mode: FileMode::Regular,
                object: blob.clone(),
                size: 1,
                binary: false,
            };
            ManifestEntry::new(
                path(&format!("many/{n:05}")),
                Origin::Tracked,
                Change::Added(content),
            )
            .expect("entry")
        })
        .collect();
    let listed = Manifest::new(base.clone(), facts.tree.clone(), many).expect("manifest");
    forge(&pair, &facts.tree, &listed);
    let preview = receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    );
    assert_eq!(preview, over);
    assert_eq!(pair.receiver.git.count("read_blob"), 0);

    let pair = Pair::new();
    let world = &pair.sender.git.world;
    let facts = world.commits.borrow()[&pair.commit].clone();
    let decoded = message::decode(&facts.message, &pair.commit).expect("decode");
    let mut files = world.files(&facts.tree).expect("tree");
    let blob = world.blob(b"x");
    files.extend((0..=budget).map(|n| TreeFile {
        path: path(&format!("many/{n:05}")),
        mode: FileMode::Regular,
        object: blob.clone(),
        size: 1,
    }));
    let tree = world.tree(files);
    let honest_entries = decoded.manifest.entries().to_vec();
    let lie = Manifest::new(
        decoded.manifest.base().clone(),
        tree.clone(),
        honest_entries,
    )
    .expect("manifest");
    forge(&pair, &tree, &lie);
    let preview = receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    );
    assert_eq!(preview, over);
    assert_eq!(pair.receiver.git.count("read_blob"), budget);
}

#[test]
fn claim_creates_a_detached_worktree_deletes_the_remote_ref_and_records_claimed() {
    let pair = Pair::new();
    receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    )
    .expect("preview");
    let head = pair.receiver.git.head.borrow().clone();

    let claimed = claim(&pair.receiver.ports(), pair.claim_request()).expect("claim");

    let expected = absolute(&format!("/work/receiver-handoffs/{}", pair.id));
    assert_eq!(claimed.worktree, expected);
    assert_eq!(claimed.state, HandoffState::Claimed);
    assert_eq!(
        pair.receiver.git.worktrees.borrow().get(&expected),
        Some(&pair.commit)
    );
    assert_eq!(
        pair.on_remote(),
        None,
        "the receiver deleted the remote ref"
    );
    assert_eq!(*pair.receiver.git.head.borrow(), head);
    let key = ("received", pair.id.clone());
    assert_eq!(
        pair.receiver.store.terminals.borrow().get(&key),
        Some(&Terminal::Claimed)
    );
    // Claiming again is acknowledged and changes nothing.
    assert_eq!(
        claim(&pair.receiver.ports(), pair.claim_request()),
        Ok(claimed)
    );
    assert_eq!(pair.receiver.git.count("add_worktree"), 1);
    let preview = receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    );
    assert_eq!(preview, Err(HandoffError::NotOnRemote));
}

#[test]
fn claim_needs_a_preview_and_a_worktree_outside_the_repository() {
    let pair = Pair::new();
    assert_eq!(
        claim(&pair.receiver.ports(), pair.claim_request()),
        Err(HandoffError::NotPreviewed)
    );
    receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    )
    .expect("preview");
    for path in [
        absolute("/work/receiver/inside"),
        PathBuf::from("relative/path"),
    ] {
        let mut request = pair.claim_request();
        request.worktree = Some(path.clone());
        assert_eq!(
            claim(&pair.receiver.ports(), request),
            Err(HandoffError::WorktreePathRefused),
            "{}",
            path.display()
        );
    }
    let mut request = pair.claim_request();
    let taken = absolute("/elsewhere/taken");
    pair.receiver
        .git
        .worktrees
        .borrow_mut()
        .insert(taken.clone(), oid("commit", b"other"));
    request.worktree = Some(taken);
    assert_eq!(
        claim(&pair.receiver.ports(), request),
        Err(HandoffError::WorktreePathTaken)
    );
    assert_eq!(pair.on_remote(), Some(pair.commit.clone()));
}

/// A directory under the system temporary directory, removed on drop.
#[cfg(unix)]
struct Scratch(PathBuf);

#[cfg(unix)]
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A claim's worktree path is checked once its existing ancestors are
/// resolved: a path under a link into the repository, the default
/// `<repo>-handoffs` when it is such a link, and a path with a `..`
/// component are all refused before anything is created.
#[cfg(unix)]
#[test]
fn a_claim_path_that_resolves_inside_the_repository_is_refused() {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("omnifrons-claim-path-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&scratch.0);
    let top = scratch.0.join("receiver");
    std::fs::create_dir_all(top.join("handoffs")).expect("receiver root");
    let top = top.canonicalize().expect("canonical root");
    let root = top.parent().expect("parent").to_owned();
    std::os::unix::fs::symlink(&top, root.join("link")).expect("link into the repository");
    let pair = Pair::with_receiver_at(NOW, &top);
    receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    )
    .expect("preview");

    for path in [
        root.join("link").join("new"),
        root.join("elsewhere")
            .join("..")
            .join("receiver")
            .join("inside"),
    ] {
        let mut request = pair.claim_request();
        request.worktree = Some(path.clone());
        assert_eq!(
            claim(&pair.receiver.ports(), request),
            Err(HandoffError::WorktreePathRefused),
            "{}",
            path.display()
        );
    }
    std::os::unix::fs::symlink(top.join("handoffs"), root.join("receiver-handoffs"))
        .expect("default parent linked into the repository");
    assert_eq!(
        claim(&pair.receiver.ports(), pair.claim_request()),
        Err(HandoffError::WorktreePathRefused),
        "the default path"
    );
    assert_eq!(pair.receiver.git.count("add_worktree"), 0);
    assert_eq!(pair.on_remote(), Some(pair.commit.clone()));
}

/// From a linked worktree (accepted since L31), a claim path inside the
/// repository's main checkout or inside any other registered worktree is
/// refused before anything is created: `git worktree add` would nest the
/// new checkout inside that one. A custom path outside every worktree is
/// accepted.
#[test]
fn from_a_linked_worktree_a_claim_path_inside_any_worktree_is_refused() {
    let main = absolute("/work/receiver");
    let other = absolute("/work/receiver-worktrees/other");
    let pair = Pair::with_receiver_at(NOW, &absolute("/work/receiver-worktrees/linked"));
    pair.receiver
        .git
        .registered
        .borrow_mut()
        .extend([main.clone(), other.clone()]);
    receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    )
    .expect("preview");

    for path in [
        main.join("inside"),
        main.join("deep").join("inside"),
        other.join("inside"),
    ] {
        let mut request = pair.claim_request();
        request.worktree = Some(path.clone());
        assert_eq!(
            claim(&pair.receiver.ports(), request),
            Err(HandoffError::WorktreePathRefused),
            "{}",
            path.display()
        );
    }
    assert_eq!(pair.receiver.git.count("add_worktree"), 0);
    assert_eq!(pair.on_remote(), Some(pair.commit.clone()));

    let outside = absolute("/work/elsewhere/claimed");
    let mut request = pair.claim_request();
    request.worktree = Some(outside.clone());
    let claimed = claim(&pair.receiver.ports(), request).expect("a path outside every worktree");
    assert_eq!(claimed.worktree, outside);
    assert_eq!(
        pair.receiver.git.worktrees.borrow().get(&outside),
        Some(&pair.commit)
    );
    assert_eq!(pair.on_remote(), None);
}

/// From a linked worktree the default claim path lands beside it,
/// outside every worktree; when that linked worktree is nested inside the
/// main checkout, its default would land inside the main checkout too,
/// and is refused.
#[test]
fn from_a_linked_worktree_the_default_claim_path_lands_outside_every_worktree() {
    let main = absolute("/work/receiver");
    let linked = absolute("/work/receiver-worktrees/linked");
    let pair = Pair::with_receiver_at(NOW, &linked);
    pair.receiver.git.registered.borrow_mut().push(main.clone());
    receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    )
    .expect("preview");

    let claimed = claim(&pair.receiver.ports(), pair.claim_request()).expect("claim");

    let expected = absolute(&format!(
        "/work/receiver-worktrees/linked-handoffs/{}",
        pair.id
    ));
    assert_eq!(claimed.worktree, expected);
    for root in [&main, &linked] {
        assert!(!claimed.worktree.starts_with(root), "{}", root.display());
    }

    let nested = Pair::with_receiver_at(NOW, &absolute("/work/receiver/.worktrees/linked"));
    nested.receiver.git.registered.borrow_mut().push(main);
    receive_preview(
        &nested.receiver.ports(),
        nested.receiver.repo(),
        &nested.managed(),
    )
    .expect("preview");
    assert_eq!(
        claim(&nested.receiver.ports(), nested.claim_request()),
        Err(HandoffError::WorktreePathRefused),
        "the default path inside the main checkout"
    );
    assert_eq!(nested.receiver.git.count("add_worktree"), 0);
    assert_eq!(nested.on_remote(), Some(nested.commit.clone()));
}

#[test]
fn a_claim_interrupted_after_its_worktree_exists_resumes() {
    for (operation, when) in [
        ("add_worktree", When::After),
        ("delete_remote_ref", When::Before),
    ] {
        let pair = Pair::new();
        receive_preview(
            &pair.receiver.ports(),
            pair.receiver.repo(),
            &pair.managed(),
        )
        .expect("preview");
        pair.receiver.git.fail_once(operation, when);
        let error = claim(&pair.receiver.ports(), pair.claim_request()).expect_err(operation);
        assert!(
            matches!(error, HandoffError::Git(_)),
            "{operation} {when:?}: {error:?}"
        );
        let key = ("received", pair.id.clone());
        assert_eq!(
            pair.receiver.store.terminals.borrow().get(&key),
            None,
            "not claimed yet"
        );

        let claimed = claim(&pair.receiver.ports(), pair.claim_request()).expect("resumed");

        assert_eq!(claimed.state, HandoffState::Claimed);
        assert_eq!(
            pair.receiver.git.count("add_worktree"),
            1,
            "{operation} {when:?}"
        );
        assert_eq!(pair.on_remote(), None);
    }
}

#[test]
fn a_lost_answer_to_the_remote_delete_ends_uncertain_not_claimed() {
    // The delete landed but its answer was lost: the retry finds the ref
    // gone and cannot tell its own delete from another claim's.
    let pair = Pair::new();
    receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    )
    .expect("preview");
    pair.receiver
        .git
        .fail_once("delete_remote_ref", When::After);
    assert!(matches!(
        claim(&pair.receiver.ports(), pair.claim_request()),
        Err(HandoffError::Git(_))
    ));
    assert_eq!(
        claim(&pair.receiver.ports(), pair.claim_request()),
        Err(HandoffError::Uncertain(UncertainReason::ClaimRaced))
    );
    assert_eq!(
        pair.receiver.git.worktrees.borrow().len(),
        1,
        "the work is kept"
    );
    let key = ("received", pair.id.clone());
    assert_eq!(pair.receiver.store.terminals.borrow().get(&key), None);
}

/// The receiver's claimed list, as rows.
fn claimed_rows(pair: &Pair) -> Vec<ClaimedItem> {
    list_claimed(&pair.receiver.ports(), pair.receiver.repo()).expect("list claimed")
}

#[test]
fn a_claim_killed_after_the_remote_delete_is_listed_as_uncertain_never_as_claimed() {
    // The kill lands after the remote ref is deleted and before the record
    // says so: a worktree, `remote_deleted=false`, no terminal marker, and
    // no remote ref for the Remote list to show (#353).
    let pair = Pair::new();
    receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    )
    .expect("preview");
    pair.receiver
        .git
        .fail_once("delete_remote_ref", When::After);
    assert!(matches!(
        claim(&pair.receiver.ports(), pair.claim_request()),
        Err(HandoffError::Git(_))
    ));
    assert_eq!(pair.on_remote(), None, "the remote ref is gone");
    let record = received(&pair);
    assert!(record.worktree.is_some() && !record.remote_deleted);
    let before = pair
        .receiver
        .store
        .records
        .borrow()
        .get(&("received", pair.id.clone()))
        .cloned();

    let rows = claimed_rows(&pair);

    assert_eq!(rows.len(), 1, "{rows:?}");
    let ClaimedItem::Interrupted(row) = &rows[0] else {
        panic!("not listed as an interrupted claim: {rows:?}");
    };
    assert_eq!(row.handoff, pair.id);
    assert_eq!(Some(&row.worktree), record.worktree.as_ref());
    assert!(row.worktree_present);
    assert_eq!(row.recorded, HandoffState::PublishedUnverified);
    assert_eq!(row.reason, UncertainReason::ClaimRaced);
    assert_eq!(
        pair.receiver
            .store
            .records
            .borrow()
            .get(&("received", pair.id.clone()))
            .cloned(),
        before,
        "listing writes nothing"
    );
}

#[test]
fn a_claim_that_ended_claim_raced_is_listed_as_uncertain_with_its_reason() {
    let pair = Pair::new();
    receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    )
    .expect("preview");
    pair.receiver
        .git
        .reject_once("delete_remote_ref", RemoteRejection::StaleLease);
    assert_eq!(
        claim(&pair.receiver.ports(), pair.claim_request()),
        Err(HandoffError::Uncertain(UncertainReason::ClaimRaced))
    );

    let rows = claimed_rows(&pair);

    assert_eq!(rows.len(), 1, "{rows:?}");
    let ClaimedItem::Interrupted(row) = &rows[0] else {
        panic!("not listed as an interrupted claim: {rows:?}");
    };
    assert_eq!(row.handoff, pair.id);
    assert_eq!(row.recorded, HandoffState::Uncertain);
    assert_eq!(row.reason, UncertainReason::ClaimRaced);
    assert_eq!(
        pair.receiver
            .store
            .terminals
            .borrow()
            .get(&("received", pair.id.clone())),
        None,
        "still not terminal"
    );
}

#[test]
fn only_a_finished_claim_is_listed_as_claimed_and_a_previewed_handoff_is_not_listed() {
    let previewed = Pair::new();
    receive_preview(
        &previewed.receiver.ports(),
        previewed.receiver.repo(),
        &previewed.managed(),
    )
    .expect("preview");
    assert_eq!(claimed_rows(&previewed), Vec::new(), "a preview only");

    claim(&previewed.receiver.ports(), previewed.claim_request()).expect("claim");
    let rows = claimed_rows(&previewed);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert!(
        matches!(&rows[0], ClaimedItem::Ready(summary) if summary.handoff == previewed.id),
        "{rows:?}"
    );
}

#[test]
fn a_claim_whose_lease_fails_is_uncertain() {
    let pair = Pair::new();
    receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    )
    .expect("preview");
    pair.receiver
        .git
        .reject_once("delete_remote_ref", RemoteRejection::StaleLease);
    assert_eq!(
        claim(&pair.receiver.ports(), pair.claim_request()),
        Err(HandoffError::Uncertain(UncertainReason::ClaimRaced))
    );
    let key = ("received", pair.id.clone());
    assert_eq!(pair.receiver.store.terminals.borrow().get(&key), None);
    let preview = receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    );
    assert_eq!(preview.map(|p| p.state), Ok(HandoffState::Uncertain));
}

#[test]
fn a_claim_whose_delete_is_refused_for_another_reason_stays_retryable() {
    // A server hook or a transient ref lock refuses the delete: not a race,
    // so nothing is recorded beyond the worktree and a retry finishes.
    let pair = Pair::new();
    receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    )
    .expect("preview");
    pair.receiver.git.reject_once(
        "delete_remote_ref",
        RemoteRejection::Refused("hook declined".into()),
    );
    assert_eq!(
        claim(&pair.receiver.ports(), pair.claim_request()),
        Err(HandoffError::PushRejected(RemoteRejection::Refused(
            "hook declined".into()
        )))
    );
    let key = ("received", pair.id.clone());
    assert_eq!(pair.receiver.store.terminals.borrow().get(&key), None);
    assert_eq!(pair.on_remote(), Some(pair.commit.clone()));
    assert_eq!(pair.receiver.git.worktrees.borrow().len(), 1);
    let preview = receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    );
    assert_eq!(
        preview.map(|p| p.state),
        Ok(HandoffState::PublishedUnverified)
    );

    let claimed = claim(&pair.receiver.ports(), pair.claim_request()).expect("retry");
    assert_eq!(claimed.state, HandoffState::Claimed);
    assert_eq!(pair.on_remote(), None);
    assert_eq!(pair.receiver.git.worktrees.borrow().len(), 1);
    assert_eq!(
        pair.receiver.store.terminals.borrow().get(&key),
        Some(&Terminal::Claimed)
    );
}

/// A resumed claim checks its journaled worktree again before it deletes
/// the remote ref: one checked out at another commit since the first
/// attempt is refused, the ref and the record kept; one removed since is
/// created again, so the claim never returns a path without the work.
#[test]
fn a_resumed_claim_rechecks_its_journaled_worktree_before_deleting_the_remote_ref() {
    let pair = Pair::new();
    receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    )
    .expect("preview");
    pair.receiver.git.reject_once(
        "delete_remote_ref",
        RemoteRejection::Refused("hook declined".into()),
    );
    assert!(matches!(
        claim(&pair.receiver.ports(), pair.claim_request()),
        Err(HandoffError::PushRejected(_))
    ));
    let journaled = absolute(&format!("/work/receiver-handoffs/{}", pair.id));
    assert_eq!(received(&pair).worktree, Some(journaled.clone()));
    let key = ("received", pair.id.clone());

    pair.receiver
        .git
        .worktrees
        .borrow_mut()
        .insert(journaled.clone(), oid("commit", b"other"));
    assert_eq!(
        claim(&pair.receiver.ports(), pair.claim_request()),
        Err(HandoffError::WorktreePathTaken),
        "the journaled worktree moved to another commit"
    );
    assert_eq!(
        pair.on_remote(),
        Some(pair.commit.clone()),
        "the remote ref is kept"
    );
    let record = received(&pair);
    assert_eq!(record.state, HandoffState::PublishedUnverified);
    assert_eq!(record.worktree, Some(journaled.clone()));
    assert!(!record.remote_deleted);
    assert_eq!(pair.receiver.store.terminals.borrow().get(&key), None);

    pair.receiver.git.worktrees.borrow_mut().remove(&journaled);
    let claimed = claim(&pair.receiver.ports(), pair.claim_request()).expect("claim again");
    assert_eq!(claimed.worktree, journaled);
    assert_eq!(
        pair.receiver.git.worktrees.borrow().get(&journaled),
        Some(&pair.commit),
        "the removed worktree is created again"
    );
    assert_eq!(pair.receiver.git.count("add_worktree"), 2);
    assert_eq!(pair.on_remote(), None);
    assert_eq!(
        pair.receiver.store.terminals.borrow().get(&key),
        Some(&Terminal::Claimed)
    );
}

/// A checkout already at the claim path whose `HEAD` is the handoff
/// commit is taken for an interrupted claim only when it is a worktree of
/// the receiving repository: another clone or repository there, at the
/// default path or a chosen one, is refused before anything changes.
#[test]
fn an_unrelated_checkout_at_the_handoff_commit_is_not_taken_for_an_interrupted_claim() {
    let pair = Pair::new();
    receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    )
    .expect("preview");
    let default = absolute(&format!("/work/receiver-handoffs/{}", pair.id));
    let chosen = absolute("/elsewhere/clone");
    for (path, requested) in [(default, None), (chosen.clone(), Some(chosen))] {
        pair.receiver
            .git
            .checkouts
            .borrow_mut()
            .insert(path.clone(), pair.commit.clone());
        let mut request = pair.claim_request();
        request.worktree = requested;
        assert_eq!(
            claim(&pair.receiver.ports(), request),
            Err(HandoffError::WorktreePathTaken),
            "{}",
            path.display()
        );
        assert_eq!(
            pair.on_remote(),
            Some(pair.commit.clone()),
            "the remote ref is kept"
        );
        assert_eq!(pair.receiver.git.count("add_worktree"), 0);
        let record = received(&pair);
        assert_eq!(record.state, HandoffState::PublishedUnverified);
        assert_eq!(record.worktree, None);
        assert!(!record.remote_deleted);
        let key = ("received", pair.id.clone());
        assert_eq!(pair.receiver.store.terminals.borrow().get(&key), None);
    }
}

/// An interrupted claim's own worktree is recognized when the path the
/// claim names reaches it through a link while Git lists the worktree by
/// its canonical path: registration is compared as containment is, once
/// existing ancestors are resolved.
#[cfg(unix)]
#[test]
fn an_interrupted_claim_resumes_into_its_own_worktree_reached_through_a_link() {
    let scratch =
        Scratch(std::env::temp_dir().join(format!("omnifrons-claim-link-{}", std::process::id())));
    let _ = std::fs::remove_dir_all(&scratch.0);
    let top = scratch.0.join("receiver");
    std::fs::create_dir_all(&top).expect("receiver root");
    std::fs::create_dir_all(scratch.0.join("real").join("claimed")).expect("worktree");
    let root = scratch.0.canonicalize().expect("canonical scratch");
    std::os::unix::fs::symlink(root.join("real"), root.join("link")).expect("link");
    let pair = Pair::with_receiver_at(NOW, &root.join("receiver"));
    receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    )
    .expect("preview");
    let named = root.join("link").join("claimed");
    pair.receiver
        .git
        .checkouts
        .borrow_mut()
        .insert(named.clone(), pair.commit.clone());
    pair.receiver
        .git
        .registered
        .borrow_mut()
        .push(root.join("real").join("claimed"));
    let mut request = pair.claim_request();
    request.worktree = Some(named.clone());

    let claimed = claim(&pair.receiver.ports(), request).expect("resumed claim");

    assert_eq!(claimed.worktree, named);
    assert_eq!(claimed.state, HandoffState::Claimed);
    assert_eq!(pair.receiver.git.count("add_worktree"), 0);
    assert_eq!(pair.on_remote(), None);
    let record = received(&pair);
    assert_eq!(record.worktree, Some(named));
    assert!(record.remote_deleted);
    let key = ("received", pair.id.clone());
    assert_eq!(
        pair.receiver.store.terminals.borrow().get(&key),
        Some(&Terminal::Claimed)
    );
}

#[test]
fn a_claim_of_a_handoff_gone_from_the_remote_creates_nothing() {
    let pair = Pair::new();
    receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    )
    .expect("preview");
    pair.sender.git.world.remote.borrow_mut().clear();
    assert_eq!(
        claim(&pair.receiver.ports(), pair.claim_request()),
        Err(HandoffError::NotOnRemote)
    );
    assert!(pair.receiver.git.worktrees.borrow().is_empty());
}

#[test]
fn the_remote_list_marks_unclaimed_refs_older_than_seven_days_for_cleanup() {
    let old = Pair::prepared_at(NOW - 8 * DAY);
    let fresh = Pair::prepared_at(NOW - DAY);
    // Both on one remote: move the fresh pair's ref onto the old pair's world.
    let world = &old.sender.git.world;
    for (name, commit) in fresh.sender.git.world.remote.borrow().iter() {
        world
            .remote
            .borrow_mut()
            .insert(name.clone(), commit.clone());
    }
    world
        .remote
        .borrow_mut()
        .insert("refs/omnifrons/handoffs/Bad/x".into(), old.commit.clone());
    receive_preview(&old.receiver.ports(), old.receiver.repo(), &old.managed()).expect("preview");

    let listing = list_remote(&old.receiver.ports(), old.receiver.repo()).expect("list");

    assert_eq!(listing.remote, "origin");
    assert_eq!(listing.unrecognized, 1);
    let rows: Vec<(HandoffId, bool, Option<HandoffState>)> = listing
        .handoffs
        .iter()
        .map(|h| (h.managed_ref.handoff().clone(), h.stale, h.received))
        .collect();
    assert_eq!(
        rows,
        [
            (
                old.id.clone(),
                true,
                Some(HandoffState::PublishedUnverified)
            ),
            (fresh.id.clone(), false, None),
        ]
    );
    let receiver = old.receiver.ports();
    assert_eq!(
        cleanup_stale(
            &receiver,
            old.receiver.repo(),
            &fresh.managed(),
            &fresh.commit
        ),
        Err(HandoffError::NotStale)
    );
    // A refusal other than a stale lease (a server hook) is not "gone".
    old.receiver.git.reject_once(
        "delete_remote_ref",
        RemoteRejection::Refused("hook declined".into()),
    );
    assert_eq!(
        cleanup_stale(&receiver, old.receiver.repo(), &old.managed(), &old.commit),
        Err(HandoffError::PushRejected(RemoteRejection::Refused(
            "hook declined".into()
        )))
    );
    assert_eq!(old.on_remote(), Some(old.commit.clone()));
    assert_eq!(
        cleanup_stale(&receiver, old.receiver.repo(), &old.managed(), &old.commit),
        Ok(StaleCleanup::Deleted)
    );
    assert_eq!(old.on_remote(), None);
    assert_eq!(
        cleanup_stale(&receiver, old.receiver.repo(), &old.managed(), &old.commit),
        Ok(StaleCleanup::NotAtExpected)
    );
}

/// Two handoffs advertised on one remote: the first previewed here, the
/// second not yet. Returns `(previewed, other)`; the remote is `other`'s
/// sender world with `previewed`'s ref added, and the receiver is
/// `previewed`'s.
fn two_advertised() -> (Pair, Pair) {
    let previewed = Pair::prepared_at(NOW - 2 * DAY);
    let other = Pair::prepared_at(NOW - DAY);
    for (name, commit) in other.sender.git.world.remote.borrow().iter() {
        previewed
            .sender
            .git
            .world
            .remote
            .borrow_mut()
            .insert(name.clone(), commit.clone());
    }
    receive_preview(
        &previewed.receiver.ports(),
        previewed.receiver.repo(),
        &previewed.managed(),
    )
    .expect("preview");
    (previewed, other)
}

/// The listing's rows as `(id, received, unreadable)`.
fn listed_rows(pair: &Pair) -> Vec<(HandoffId, Option<HandoffState>, Option<UnreadableReason>)> {
    list_remote(&pair.receiver.ports(), pair.receiver.repo())
        .expect("list")
        .handoffs
        .iter()
        .map(|h| (h.managed_ref.handoff().clone(), h.received, h.unreadable))
        .collect()
}

#[test]
fn a_garbage_received_record_is_one_flagged_row_and_the_healthy_one_is_listed_as_before() {
    let (previewed, other) = two_advertised();
    previewed
        .receiver
        .store
        .save(Role::Receiver, &other.id, "not a record")
        .expect("save");
    assert_eq!(
        listed_rows(&previewed),
        [
            (
                previewed.id.clone(),
                Some(HandoffState::PublishedUnverified),
                None
            ),
            (
                other.id.clone(),
                None,
                Some(UnreadableReason::RecordUnreadable)
            ),
        ]
    );
}

#[test]
fn a_store_that_cannot_answer_for_one_record_is_flagged_for_the_store_only() {
    for through_terminal in [false, true] {
        let (previewed, other) = two_advertised();
        previewed
            .receiver
            .store
            .save(
                Role::Receiver,
                &other.id,
                &received(&previewed).encode().expect("encode"),
            )
            .expect("save");
        let failures = if through_terminal {
            &previewed.receiver.store.terminal_failures
        } else {
            &previewed.receiver.store.load_failures
        };
        failures
            .borrow_mut()
            .insert(other.id.clone(), HandoffStoreError::Unavailable);
        let rows = listed_rows(&previewed);
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert_eq!(rows[0].2, None, "the healthy row is unflagged");
        assert_eq!(
            rows[1],
            (
                other.id.clone(),
                None,
                Some(UnreadableReason::StoreUnavailable)
            ),
            "terminal: {through_terminal}"
        );
    }
}

#[test]
fn a_malformed_stored_file_is_a_record_failure_row() {
    let (previewed, other) = two_advertised();
    previewed
        .receiver
        .store
        .load_failures
        .borrow_mut()
        .insert(other.id.clone(), HandoffStoreError::Malformed);
    assert_eq!(
        listed_rows(&previewed)[1],
        (
            other.id.clone(),
            None,
            Some(UnreadableReason::RecordUnreadable)
        )
    );
}

fn discard_received(pair: &Pair, id: &HandoffId) -> Result<(), HandoffError> {
    discard_unreadable(&pair.receiver.ports(), pair.receiver.repo(), id)
}

#[test]
fn an_unreadable_record_of_a_handoff_never_claimed_is_set_aside_and_the_listing_recovers() {
    let (previewed, other) = two_advertised();
    previewed
        .receiver
        .store
        .save(Role::Receiver, &other.id, "not a record")
        .expect("save");
    let before = listed_rows(&previewed);
    assert_eq!(
        before[1].2,
        Some(UnreadableReason::RecordUnreadable),
        "{before:?}"
    );

    assert_eq!(discard_received(&previewed, &other.id), Ok(()));

    assert_eq!(
        previewed.receiver.store.load(Role::Receiver, &other.id),
        Err(HandoffStoreError::NotFound)
    );
    assert_eq!(previewed.receiver.store.discarded.borrow().len(), 1);
    assert_eq!(
        listed_rows(&previewed),
        [
            (
                previewed.id.clone(),
                Some(HandoffState::PublishedUnverified),
                None
            ),
            (other.id.clone(), None, None),
        ],
        "the healthy row is unchanged and the discarded one is advertised again, unseen"
    );
}

#[test]
fn an_unreadable_record_the_remote_does_not_advertise_is_refused_and_kept() {
    let (previewed, _other) = two_advertised();
    // Another project's garbage record, or a stale id: the text names no
    // project and no ref of it is on this project's remote.
    let foreign = HandoffId::parse("20261201T130000Z-00000000000000b1").expect("id");
    previewed
        .receiver
        .store
        .save(Role::Receiver, &foreign, "not a record")
        .expect("save");
    assert_eq!(
        discard_received(&previewed, &foreign),
        Err(HandoffError::Resume(ResumeRefusal::NotDiscardable))
    );
    assert_eq!(
        previewed.receiver.store.load(Role::Receiver, &foreign),
        Ok("not a record".to_owned())
    );
    assert!(previewed.receiver.store.discarded.borrow().is_empty());
}

#[test]
fn a_remote_that_cannot_be_listed_refuses_the_discard_and_leaves_the_record() {
    let (previewed, other) = two_advertised();
    previewed
        .receiver
        .store
        .save(Role::Receiver, &other.id, "not a record")
        .expect("save");
    let git = &previewed.receiver.git;
    git.fail_once("list_remote_refs", When::Before);
    let listing_error = list_remote(&previewed.receiver.ports(), previewed.receiver.repo())
        .expect_err("the listing fails");
    git.fail_once("list_remote_refs", When::Before);
    assert_eq!(discard_received(&previewed, &other.id), Err(listing_error));
    assert_eq!(
        previewed.receiver.store.load(Role::Receiver, &other.id),
        Ok("not a record".to_owned())
    );
    assert!(previewed.receiver.store.discarded.borrow().is_empty());
}

#[test]
fn every_local_refusal_asks_the_remote_nothing() {
    let (previewed, other) = two_advertised();
    let git = &previewed.receiver.git;
    let calls = git.count("list_remote_refs");

    // A readable record.
    assert_eq!(
        discard_received(&previewed, &previewed.id),
        Err(HandoffError::Resume(ResumeRefusal::NotDiscardable))
    );
    assert_eq!(git.count("list_remote_refs"), calls, "readable record");

    // Another project's record: its project line reads, the rest does not.
    let mut record = received(&previewed);
    record.project =
        ProjectIdentity::from_roots([oid("commit", b"another project's root")]).expect("project");
    let encoded = record.encode().expect("encode");
    let text = encoded.replace("remote-deleted=5:false", "remote-deleted=7:unknown");
    assert_ne!(text, encoded, "the flag is corrupted");
    assert!(ReceivedRecord::decode(&text).is_err(), "unreadable");
    previewed
        .receiver
        .store
        .save(Role::Receiver, &other.id, &text)
        .expect("save");
    assert_eq!(
        discard_received(&previewed, &other.id),
        Err(HandoffError::Resume(ResumeRefusal::NotDiscardable))
    );
    assert_eq!(git.count("list_remote_refs"), calls, "another project");

    // A record the store fails to read right now.
    previewed
        .receiver
        .store
        .load_failures
        .borrow_mut()
        .insert(other.id.clone(), HandoffStoreError::Unavailable);
    assert_eq!(
        discard_received(&previewed, &other.id),
        Err(HandoffError::Store(HandoffStoreError::Unavailable))
    );
    assert_eq!(git.count("list_remote_refs"), calls, "store unavailable");
    assert!(previewed.receiver.store.discarded.borrow().is_empty());
}

#[test]
fn a_readable_received_record_is_still_refused_and_left_byte_identical() {
    let (previewed, _other) = two_advertised();
    let record = received(&previewed).encode().expect("encode");
    assert_eq!(
        discard_received(&previewed, &previewed.id),
        Err(HandoffError::Resume(ResumeRefusal::NotDiscardable))
    );
    assert_eq!(received(&previewed).encode().expect("encode"), record);
    assert!(previewed.receiver.store.discarded.borrow().is_empty());
}

#[test]
fn a_received_row_unreadable_through_store_io_is_never_set_aside() {
    let (previewed, other) = two_advertised();
    previewed
        .receiver
        .store
        .save(Role::Receiver, &other.id, "not a record")
        .expect("save");
    previewed
        .receiver
        .store
        .load_failures
        .borrow_mut()
        .insert(other.id.clone(), HandoffStoreError::Unavailable);
    assert_eq!(
        discard_received(&previewed, &other.id),
        Err(HandoffError::Store(HandoffStoreError::Unavailable))
    );
    assert!(previewed.receiver.store.discarded.borrow().is_empty());
}

#[test]
fn a_handoff_with_no_record_is_not_discardable() {
    let (previewed, other) = two_advertised();
    assert_eq!(
        discard_received(&previewed, &other.id),
        Err(HandoffError::Resume(ResumeRefusal::NotDiscardable))
    );
}

/// An absolute repository path whose parent directory name holds a byte
/// that is not valid UTF-8 (Unix only: other platforms cannot name one).
#[cfg(unix)]
fn non_utf8_repository() -> PathBuf {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let mut path = absolute("/work");
    path.push(OsStr::from_bytes(b"caf\xe9"));
    path.push("receiver");
    path
}

#[cfg(unix)]
#[test]
fn a_claim_whose_worktree_path_is_not_utf8_is_refused_before_anything_is_changed() {
    let pair = Pair::with_receiver_at(NOW, &non_utf8_repository());
    receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    )
    .expect("preview");
    let before = received(&pair).encode().expect("encode");

    assert_eq!(
        claim(&pair.receiver.ports(), pair.claim_request()),
        Err(HandoffError::WorktreePathRefused)
    );

    assert_eq!(
        pair.on_remote(),
        Some(pair.commit.clone()),
        "the remote ref is not consumed"
    );
    assert!(
        pair.receiver.git.worktrees.borrow().is_empty(),
        "no worktree is created"
    );
    assert_eq!(received(&pair).encode().expect("encode"), before);
    assert_eq!(
        pair.receiver.store.terminal(Role::Receiver, &pair.id),
        Ok(None)
    );
}

#[cfg(unix)]
#[test]
fn a_record_never_holds_a_lossy_copy_of_a_non_utf8_worktree_path() {
    use omnifrons_app::handoff::record::RecordError;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let pair = Pair::new();
    receive_preview(
        &pair.receiver.ports(),
        pair.receiver.repo(),
        &pair.managed(),
    )
    .expect("preview");
    let mut record = received(&pair);
    record.worktree = Some(absolute("/work").join(OsStr::from_bytes(b"caf\xe9")));
    assert_eq!(record.encode(), Err(RecordError));

    record.worktree = Some(absolute("/work/café"));
    let text = record.encode().expect("a UTF-8 path encodes");
    assert!(text.contains("café"), "{text}");
    assert!(!text.contains('\u{fffd}'), "{text}");
    assert_eq!(ReceivedRecord::decode(&text).expect("decode"), record);
}
