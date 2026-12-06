//! S2-S4: prepare refuses a live harness, builds the candidate without
//! touching the checkout, previews every class, records the binding; the
//! user opts untracked files in; every block is named and refuses
//! approval; approval rebuilds and refuses on drift.

use omnifrons_app::handoff::git_port::GitDirectory;
use omnifrons_app::handoff::{HandoffError, HarnessRun, approve, prepare};
use omnifrons_domain::handoff::candidate::{
    BindingPart, DivergentState, ExclusionClass, FilterFinding, NotApprovable, PathBlockReason,
    Preview, RepositoryBlock, SecretRule,
};
use omnifrons_domain::handoff::credential_scan::CredentialPathRule;
use omnifrons_domain::handoff::manifest::{ChangeKind, Origin};
use omnifrons_domain::handoff::state::HandoffState;
use omnifrons_domain::outbox::{OutboxPath, RunId};
use omnifrons_domain::scope::ProcessTerminalState;
use omnifrons_domain::switch_checkpoint::Unproven;

use std::time::{Duration, SystemTime};

use omnifrons_app::contract::approval_store::FixedClock;

use crate::support::{
    DAY, Device, FakeGit, NOW, Node, World, absolute, path, prepared, request, sent,
};

fn device(files: &[(&str, &[u8])]) -> Device {
    Device::new(FakeGit::new(&World::new(), &absolute("/work/repo"), files))
}

fn paths<'a>(
    entries: impl Iterator<Item = &'a omnifrons_domain::handoff::manifest::ManifestEntry>,
) -> Vec<String> {
    entries.map(|e| e.path().to_string()).collect()
}

#[test]
fn prepare_refuses_while_the_harness_run_is_not_proven_stopped() {
    let device = device(&[("a.txt", b"a\n")]);
    let run = Some(RunId::new("run-1").expect("run id"));
    for (terminal, reason) in [
        (None, Unproven::RunNotTerminal),
        (
            Some(ProcessTerminalState::OrphanRiskUncertain),
            Unproven::DescendantsUnproven,
        ),
    ] {
        let mut request = request(&device, &[]);
        request.harness = HarnessRun {
            run: run.clone(),
            terminal,
            adapter: None,
        };
        let error = prepare(&device.ports(), request).expect_err("refused");
        assert_eq!(error, HandoffError::HarnessActive(reason));
    }
    assert!(
        device.git.calls.borrow().is_empty(),
        "no Git call before the stop is proven"
    );
    assert!(device.store.records.borrow().is_empty());
    // A run that exited is stopped.
    let mut request = request(&device, &[]);
    request.harness = HarnessRun {
        run,
        terminal: Some(ProcessTerminalState::Exited { code: Some(0) }),
        adapter: None,
    };
    prepare(&device.ports(), request).expect("prepared");
}

#[test]
fn the_preview_accounts_for_every_change_and_class_and_the_binding_is_recorded() {
    let device = device(&[
        ("a.txt", b"a\n"),
        ("gone.txt", b"g\n"),
        ("keep.txt", b"k\n"),
    ]);
    let head = device.git.head.borrow().clone();
    device.git.write("a.txt", b"changed\n");
    device.git.remove("gone.txt");
    device.git.write("picked.txt", b"new\n");
    device.git.write("left.txt", b"left\n");
    device.git.write("build.log", b"log\n");
    device.git.ignored.borrow_mut().insert("build.log".into());
    device.git.write("out/assets/report.pdf", b"%PDF\n");
    device.git.write(".omnifrons/state.json", b"{}\n");
    let mut request = request(&device, &["picked.txt"]);
    request.outbox = OutboxPath::new("out/assets").expect("outbox");

    let prepared = prepare(&device.ports(), request).expect("prepare");
    let preview = &prepared.preview;

    assert_eq!(paths(preview.tracked_changes()), ["a.txt"]);
    assert_eq!(paths(preview.deletions()), ["gone.txt"]);
    assert_eq!(paths(preview.selected_untracked()), ["picked.txt"]);
    let exclusions: Vec<(String, ExclusionClass)> = preview
        .exclusions()
        .iter()
        .map(|e| (e.path.to_string(), e.class))
        .collect();
    assert_eq!(
        exclusions,
        [
            (
                ".omnifrons/state.json".into(),
                ExclusionClass::ProductDirectory
            ),
            ("build.log".into(), ExclusionClass::Ignored),
            ("left.txt".into(), ExclusionClass::UntrackedNotSelected),
            ("out/assets/report.pdf".into(), ExclusionClass::Outbox),
        ]
    );
    assert!(preview.path_blocks().is_empty() && preview.repository_blocks().is_empty());
    let manifest = preview.manifest().expect("candidate");
    assert_eq!(Some(manifest.base()), head.as_ref());
    let kinds: Vec<(String, ChangeKind, Origin)> = manifest
        .entries()
        .iter()
        .map(|e| (e.path().to_string(), e.kind(), e.origin()))
        .collect();
    assert_eq!(
        kinds,
        [
            ("a.txt".into(), ChangeKind::Modified, Origin::Tracked),
            ("gone.txt".into(), ChangeKind::Deleted, Origin::Tracked),
            (
                "picked.txt".into(),
                ChangeKind::Added,
                Origin::SelectedUntracked
            ),
        ]
    );
    // The candidate is the base plus exactly these changes.
    let tree = device.git.world.trees.borrow()[manifest.tree()].clone();
    let names: Vec<String> = tree.iter().map(|f| f.path.to_string()).collect();
    assert_eq!(names, ["a.txt", "keep.txt", "picked.txt"]);
    // Recorded `prepared`, bound, not approved; nothing moved.
    assert!(prepared.recorded);
    assert_eq!(prepared.remote.as_deref(), Some("origin"));
    let record = sent(&device, preview.handoff());
    assert_eq!(record.state, HandoffState::Prepared);
    assert_eq!(Some(record.binding), preview.binding());
    assert!(!record.approved);
    assert_eq!(record.selected, [path("picked.txt")]);
    assert_eq!(*device.git.head.borrow(), head);
    for write in ["create_commit", "create_ref", "push", "add_worktree"] {
        assert_eq!(device.git.count(write), 0, "{write}");
    }
}

/// A tracked file removed from the index (`git rm --cached`) but still in
/// the worktree travels as the worktree's file: modified when its bytes
/// changed, nothing at all when they did not; never a deletion.
#[test]
fn a_file_removed_from_the_index_but_kept_travels_as_the_worktree_file() {
    let device = device(&[("kept.txt", b"same\n"), ("edited.txt", b"before\n")]);
    device.git.write("edited.txt", b"after\n");
    for name in ["kept.txt", "edited.txt"] {
        device.git.index_removed.borrow_mut().insert(name.into());
    }

    let preview = prepared(&device, &[]).preview;

    assert_eq!(paths(preview.deletions()), Vec::<String>::new());
    assert_eq!(paths(preview.tracked_changes()), ["edited.txt"]);
    assert!(
        preview.exclusions().is_empty(),
        "{:?}",
        preview.exclusions()
    );
    let manifest = preview.manifest().expect("candidate");
    let tree = device.git.world.trees.borrow()[manifest.tree()].clone();
    let names: Vec<String> = tree.iter().map(|f| f.path.to_string()).collect();
    assert_eq!(names, ["edited.txt", "kept.txt"]);
}

/// One device's handoff ids ascend: prepares in the same second, and one
/// after the clock went back, each get an id greater than every id the
/// store already holds.
#[test]
fn handoff_ids_ascend_within_a_second_and_after_the_clock_goes_back() {
    let mut device = device(&[("a.txt", b"a\n")]);
    device.git.write("a.txt", b"changed\n");
    let mut ids = Vec::new();
    for _ in 0..12 {
        ids.push(prepared(&device, &[]).preview.handoff().clone());
    }
    assert!(ids.windows(2).all(|pair| pair[0] < pair[1]), "{ids:?}");

    device.clock = FixedClock::new(SystemTime::UNIX_EPOCH + Duration::from_secs(NOW - DAY));
    let after_rewind = prepared(&device, &[]).preview.handoff().clone();
    assert!(&after_rewind > ids.last().expect("ids"), "{after_rewind}");
}

#[test]
fn an_untracked_file_travels_only_when_the_user_selects_it() {
    let device = device(&[("a.txt", b"a\n")]);
    device.git.write("notes.md", b"todo\n");
    let unselected = prepared(&device, &[]).preview;
    assert_eq!(unselected.selected_untracked().count(), 0);
    assert_eq!(
        unselected.exclusions()[0].class,
        ExclusionClass::UntrackedNotSelected
    );
    let selected = prepared(&device, &["notes.md"]).preview;
    assert_eq!(paths(selected.selected_untracked()), ["notes.md"]);
    assert!(selected.exclusions().is_empty());
    assert_ne!(selected.binding(), unselected.binding());
}

#[test]
fn every_block_is_named_with_its_reasons_and_refuses_approval() {
    let device = device(&[("a.txt", b"a\n"), (".env", b"A=1\n"), ("data.bin", b"x")]);
    device.git.write(".env", b"A=2\n");
    device
        .git
        .write("config.txt", b"token = ghp_abcdefghijkl\n");
    device
        .git
        .write("big.txt", &vec![b'a'; 5 * 1024 * 1024 + 1]);
    device.git.put("link", Node::Link("../outside".into()));
    device
        .git
        .write("data.bin", b"version https://git-lfs.github.com/spec/v1\n");
    device
        .git
        .filters
        .borrow_mut()
        .insert("data.bin".into(), FilterFinding::LfsPointer);
    device.git.nested.borrow_mut().push("vendor/lib".into());
    device
        .git
        .submodules
        .borrow_mut()
        .push(("sub".into(), true));
    device.git.write("image.png", b"\x89PNG\0\0");
    device.git.write("photo.jpg", b"\xff\xd8\0");
    let selected = ["config.txt", "big.txt", "link", "vendor/lib", "image.png"];

    let preview = prepared(&device, &selected).preview;

    let blocks: Vec<(String, Vec<PathBlockReason>)> = preview
        .path_blocks()
        .iter()
        .map(|b| (b.path.to_string(), b.reasons.clone()))
        .collect();
    let limit = 5 * 1024 * 1024;
    assert_eq!(
        blocks,
        [
            (
                ".env".into(),
                vec![PathBlockReason::SuspectedSecret(
                    SecretRule::CredentialPath(CredentialPathRule::DotEnv)
                )]
            ),
            (
                "big.txt".into(),
                vec![
                    PathBlockReason::ContentNotScanned,
                    PathBlockReason::Oversized {
                        size: limit + 1,
                        limit
                    }
                ]
            ),
            (
                "config.txt".into(),
                vec![PathBlockReason::SuspectedSecret(
                    SecretRule::SecretShapedContent
                )]
            ),
            ("data.bin".into(), vec![PathBlockReason::LfsPointer]),
            ("link".into(), vec![PathBlockReason::SymlinkEscapesRoot]),
            (
                "sub".into(),
                vec![
                    PathBlockReason::DirtySubmodule,
                    PathBlockReason::UnreachableSubmodulePointer
                ]
            ),
            ("vendor/lib".into(), vec![PathBlockReason::NestedRepository]),
        ]
    );
    // A selected binary file travels; an unselected one is excluded.
    assert_eq!(paths(preview.selected_untracked()), ["image.png"]);
    let excluded: Vec<(String, ExclusionClass)> = preview
        .exclusions()
        .iter()
        .map(|e| (e.path.to_string(), e.class))
        .collect();
    assert_eq!(
        excluded,
        [("photo.jpg".into(), ExclusionClass::UntrackedNotSelected)]
    );
    let entries = preview.manifest().expect("candidate").entries();
    assert!(entries.iter().all(|e| e.path().as_str() == "image.png"));
    assert!(entries[0].content().expect("content").binary);

    let error = approve(&device.ports(), device.repo(), preview.handoff()).expect_err("blocked");
    assert_eq!(
        error,
        HandoffError::NotApprovable(NotApprovable::Blocked {
            paths: 7,
            repository: 0
        })
    );
    assert!(!sent(&device, preview.handoff()).approved);
}

/// A path is classified and scanned as the build captured it, never as an
/// earlier look saw it: a link that became a file is scanned (and here
/// blocks on secret-shaped content), and a file that became a link to
/// outside the root is blocked as one.
#[test]
fn a_path_that_changes_type_before_the_build_is_classified_as_built() {
    let device = device(&[("a.txt", b"a\n"), ("b.txt", b"b\n")]);
    device.git.put("newlink", Node::Link("a.txt".into()));
    device.git.write("b.txt", b"b, changed\n");
    device.git.swap_on_build.borrow_mut().extend([
        (
            "newlink".to_owned(),
            Node::File(b"token = ghp_abcdefghijkl\n".to_vec()),
        ),
        ("b.txt".to_owned(), Node::Link("../outside".into())),
    ]);

    let preview = prepared(&device, &["newlink"]).preview;

    let blocks: Vec<(String, Vec<PathBlockReason>)> = preview
        .path_blocks()
        .iter()
        .map(|b| (b.path.to_string(), b.reasons.clone()))
        .collect();
    assert_eq!(
        blocks,
        [
            ("b.txt".into(), vec![PathBlockReason::SymlinkEscapesRoot]),
            (
                "newlink".into(),
                vec![PathBlockReason::SuspectedSecret(
                    SecretRule::SecretShapedContent
                )]
            ),
        ]
    );
}

/// A device whose prepare builds twice: `config.txt`, selected, blocks on
/// its content, so a second build leaves it out. `b.txt` is a tracked
/// file holding `../outside`; between the two builds it becomes
/// `second`.
fn rebuilt_with(second: Node) -> Device {
    let device = device(&[("a.txt", b"a\n"), ("b.txt", b"b\n")]);
    device.git.write("b.txt", b"../outside");
    device
        .git
        .write("config.txt", b"token = ghp_abcdefghijkl\n");
    device
        .git
        .swap_on_second_build
        .borrow_mut()
        .push(("b.txt".to_owned(), second));
    device
}

/// A path whose bytes change between the two builds of one prepare means
/// the worktree moved: the second build is refused.
#[test]
fn a_content_change_between_the_two_builds_is_refused() {
    let device = rebuilt_with(Node::File(b"../elsewhere".to_vec()));

    let error = prepare(&device.ports(), request(&device, &["config.txt"])).expect_err("moved");

    assert_eq!(error, HandoffError::WorktreeChanged);
    assert_eq!(device.git.count("build_candidate"), 2);
    assert!(device.store.records.borrow().is_empty());
}

/// So does a path whose mode changes while its blob stays the same: a file
/// holding `../outside` that becomes a link to `../outside` is never
/// accepted on the first build's classification (a file), which would let
/// a link escaping the root travel.
#[test]
fn a_mode_change_between_the_two_builds_is_refused() {
    let device = rebuilt_with(Node::Link("../outside".into()));

    let error = prepare(&device.ports(), request(&device, &["config.txt"])).expect_err("moved");

    assert_eq!(error, HandoffError::WorktreeChanged);
    assert_eq!(device.git.count("build_candidate"), 2);
    assert!(device.store.records.borrow().is_empty());
}

/// A link travels only with what it names: a target that is not selected,
/// ignored or deleted blocks the link with its own reason; a tracked file,
/// a directory holding tracked files, or a selected file lets it travel.
#[test]
fn a_link_travels_only_with_its_target() {
    let device = device(&[
        ("a.txt", b"a\n"),
        ("gone.txt", b"g\n"),
        ("src/x.txt", b"x\n"),
    ]);
    device.git.remove("gone.txt");
    device.git.write("notes.md", b"left\n");
    device.git.write("picked.md", b"picked\n");
    device.git.write("build.log", b"log\n");
    device.git.ignored.borrow_mut().insert("build.log".into());
    for (link, target) in [
        ("to-unselected", "notes.md"),
        ("to-ignored", "build.log"),
        ("to-deleted", "gone.txt"),
        ("to-nothing", "missing.txt"),
        ("to-tracked", "a.txt"),
        ("to-dir", "src"),
        ("to-selected", "picked.md"),
        ("to-root", "."),
    ] {
        device.git.put(link, Node::Link(target.into()));
    }
    let selected = [
        "picked.md",
        "to-unselected",
        "to-ignored",
        "to-deleted",
        "to-nothing",
        "to-tracked",
        "to-dir",
        "to-selected",
        "to-root",
    ];

    let preview = prepared(&device, &selected).preview;

    let blocked: Vec<(String, Vec<PathBlockReason>)> = preview
        .path_blocks()
        .iter()
        .map(|b| (b.path.to_string(), b.reasons.clone()))
        .collect();
    let not_included = || vec![PathBlockReason::SymlinkTargetNotIncluded];
    assert_eq!(
        blocked,
        [
            ("to-deleted".into(), not_included()),
            ("to-ignored".into(), not_included()),
            ("to-nothing".into(), not_included()),
            ("to-unselected".into(), not_included()),
        ]
    );
    assert_eq!(
        paths(preview.selected_untracked()),
        [
            "picked.md",
            "to-dir",
            "to-root",
            "to-selected",
            "to-tracked"
        ]
    );
}

/// The links of `pairs`, each selected, put in `device`'s worktree.
fn links(device: &Device, pairs: &[(&str, &str)]) -> Vec<String> {
    for (link, target) in pairs {
        device.git.put(link, Node::Link((*target).into()));
    }
    pairs.iter().map(|(link, _)| (*link).to_owned()).collect()
}

/// The blocked paths of `preview`, each with its reasons.
fn blocked(preview: &Preview) -> Vec<(String, Vec<PathBlockReason>)> {
    preview
        .path_blocks()
        .iter()
        .map(|b| (b.path.to_string(), b.reasons.clone()))
        .collect()
}

/// A link travels only when its chain does: in `p -> q -> r -> missing`
/// every link blocks, not just the last; a link naming a directory whose
/// only path is a blocked link blocks too; a chain ending at a tracked
/// file travels whole.
#[test]
fn a_link_chain_travels_only_when_its_end_does() {
    let device = device(&[("a.txt", b"a\n")]);
    let selected = links(
        &device,
        &[
            ("p", "q"),
            ("q", "r"),
            ("r", "missing"),
            ("to-dir", "d"),
            ("d/l", "../missing"),
            ("x", "y"),
            ("y", "a.txt"),
        ],
    );
    let selected: Vec<&str> = selected.iter().map(String::as_str).collect();

    let preview = prepared(&device, &selected).preview;

    let not_included = || vec![PathBlockReason::SymlinkTargetNotIncluded];
    assert_eq!(
        blocked(&preview),
        [
            ("d/l".into(), not_included()),
            ("p".into(), not_included()),
            ("q".into(), not_included()),
            ("r".into(), not_included()),
            ("to-dir".into(), not_included()),
        ]
    );
    assert_eq!(paths(preview.selected_untracked()), ["x", "y"]);
}

/// Links naming each other in a cycle never resolve to a file or a
/// directory: every link on the cycle blocks, and so does a link naming
/// one of them, whatever order the links are classified in.
#[test]
fn links_naming_each_other_in_a_cycle_block() {
    let device = device(&[("a.txt", b"a\n")]);
    let selected = links(
        &device,
        &[("c", "d"), ("d", "c"), ("self", "self"), ("into", "d")],
    );
    let selected: Vec<&str> = selected.iter().map(String::as_str).collect();

    let preview = prepared(&device, &selected).preview;

    let not_included = || vec![PathBlockReason::SymlinkTargetNotIncluded];
    assert_eq!(
        blocked(&preview),
        [
            ("c".into(), not_included()),
            ("d".into(), not_included()),
            ("into".into(), not_included()),
            ("self".into(), not_included()),
        ]
    );
    assert_eq!(preview.selected_untracked().count(), 0);
}

#[test]
fn a_tracked_binary_change_needs_the_same_opt_in() {
    let device = device(&[("logo.png", b"\x89PNG\0a")]);
    device.git.write("logo.png", b"\x89PNG\0b");
    let unselected = prepared(&device, &[]).preview;
    assert_eq!(
        unselected.exclusions()[0].class,
        ExclusionClass::BinaryNotSelected
    );
    assert_eq!(unselected.tracked_changes().count(), 0);
    let selected = prepared(&device, &["logo.png"]).preview;
    assert_eq!(paths(selected.tracked_changes()), ["logo.png"]);
}

#[test]
fn repository_blocks_refuse_approval() {
    let device = device(&[("a.txt", b"a\n")]);
    *device.git.upstream.borrow_mut() = None;
    device
        .git
        .divergent
        .borrow_mut()
        .push(DivergentState::Merge);
    let preview = prepared(&device, &[]).preview;
    assert_eq!(
        preview.repository_blocks(),
        [
            RepositoryBlock::NoUpstream,
            RepositoryBlock::Divergent(DivergentState::Merge)
        ]
    );
    let error = approve(&device.ports(), device.repo(), preview.handoff()).expect_err("blocked");
    assert_eq!(
        error,
        HandoffError::NotApprovable(NotApprovable::Blocked {
            paths: 0,
            repository: 2
        })
    );
}

#[test]
fn an_unborn_branch_has_no_candidate_and_records_nothing() {
    let device = device(&[]);
    *device.git.head.borrow_mut() = None;
    let prepared = prepared(&device, &[]);
    assert_eq!(
        prepared.preview.repository_blocks()[0],
        RepositoryBlock::NoHead
    );
    assert!(prepared.preview.manifest().is_none() && !prepared.recorded);
    assert!(device.store.records.borrow().is_empty());
}

#[test]
fn prepare_refuses_a_folder_that_is_not_the_root_and_a_shallow_clone() {
    let device = device(&[("a.txt", b"a\n")]);
    let mut nested = request(&device, &[]);
    nested.repo = device.repo().join("src");
    assert_eq!(
        prepare(&device.ports(), nested),
        Err(HandoffError::NotRepositoryRoot)
    );
    device.git.shallow.set(true);
    assert_eq!(
        prepare(&device.ports(), request(&device, &[])),
        Err(HandoffError::ShallowRepository)
    );
}

/// A worktree whose Git directory is redirected outside it other than as
/// a registered linked worktree (a `.git` file naming another repository:
/// TM-001 lists it as execution-capable configuration) is refused before
/// Git reads its status or writes an object, conservatively: no consent
/// opens it.
#[test]
fn a_redirected_git_directory_is_refused_before_any_build() {
    let device = device(&[("a.txt", b"a\n")]);
    device.git.write("a.txt", b"changed\n");
    device.git.git_dir.set(GitDirectory::Redirected);

    assert_eq!(
        prepare(&device.ports(), request(&device, &[])),
        Err(HandoffError::NotRepositoryRoot)
    );
    for call in ["status", "build_candidate", "create_commit"] {
        assert_eq!(device.git.count(call), 0, "{call}");
    }
    assert!(device.store.records.borrow().is_empty());
}

/// A linked worktree its repository registered back to it (a claim's
/// worktree, say) is prepared from like a checkout that holds its own Git
/// directory: the work can be handed back from it.
#[test]
fn a_linked_worktree_is_prepared_from() {
    let device = device(&[("a.txt", b"a\n")]);
    device.git.write("a.txt", b"changed\n");
    device.git.git_dir.set(GitDirectory::Linked);

    let prepared = prepared(&device, &[]);

    assert_eq!(paths(prepared.preview.tracked_changes()), ["a.txt"]);
    assert!(prepared.recorded);
}

#[test]
fn approval_binds_the_preview_and_refuses_a_drifted_candidate() {
    let device = device(&[("a.txt", b"a\n")]);
    device.git.write("a.txt", b"one\n");
    let preview = prepared(&device, &[]).preview;
    let binding = approve(&device.ports(), device.repo(), preview.handoff()).expect("approve");
    assert_eq!(Some(binding), preview.binding());
    assert!(sent(&device, preview.handoff()).approved);

    let later = prepared(&device, &[]).preview;
    device.git.write("a.txt", b"two\n");
    let HandoffError::Drift(drift) =
        approve(&device.ports(), device.repo(), later.handoff()).expect_err("drift")
    else {
        panic!("not a drift");
    };
    assert_eq!(drift.changed(), [BindingPart::Tree, BindingPart::Manifest]);
    assert!(!sent(&device, later.handoff()).approved);

    let moved = prepared(&device, &[]).preview;
    let head = device.git.head.borrow().clone().expect("head");
    device.git.commit_worktree(&[head]);
    let HandoffError::Drift(drift) =
        approve(&device.ports(), device.repo(), moved.handoff()).expect_err("drift")
    else {
        panic!("not a drift");
    };
    assert_eq!(drift.changed(), [BindingPart::Base, BindingPart::Manifest]);
}
