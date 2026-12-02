//! Path classification (S2-S4), the preview and its approval binding.

use omnifrons_domain::handoff::candidate::{
    ApprovalBinding, BindingPart, CandidatePolicy, DEFAULT_MAX_FILE_BYTES, Disposition,
    DivergentState, Exclusion, ExclusionClass, FilterFinding, LinkTarget, NotApprovable,
    PRODUCT_DIRECTORY, PathBlock, PathBlockReason, PathFacts, PathKind, PathStatus, Preview,
    PreviewError, PreviewParts, RepositoryBlock, SecretRule, classify, link_target,
};
use omnifrons_domain::handoff::credential_scan::{ContentScan, CredentialPathRule};
use omnifrons_domain::handoff::ids::{GitObjectId, HandoffId, ManifestDigest};
use omnifrons_domain::handoff::manifest::{
    Change, ChangeKind, Content, FileMode, Manifest, ManifestEntry, Origin, RepoPath,
};
use omnifrons_domain::outbox::OutboxPath;

const BASE: &str = "1111111111111111111111111111111111111111";
const TREE: &str = "2222222222222222222222222222222222222222";
const BLOB: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn oid(text: &str) -> GitObjectId {
    GitObjectId::parse(text).expect("a valid object id")
}

fn path(text: &str) -> RepoPath {
    RepoPath::new(text).expect("a valid path")
}

fn policy() -> CandidatePolicy {
    CandidatePolicy::new(OutboxPath::default_path())
}

/// A tracked, modified, clean text file of 10 bytes, not selected.
fn file(text: &str) -> PathFacts {
    PathFacts {
        path: path(text),
        status: PathStatus::Tracked(ChangeKind::Modified),
        kind: PathKind::File {
            content: Some(ContentScan::Clean),
        },
        size: 10,
        filter: None,
        selected: false,
    }
}

fn untracked(text: &str, selected: bool) -> PathFacts {
    PathFacts {
        status: PathStatus::Untracked,
        selected,
        ..file(text)
    }
}

fn excluded(class: ExclusionClass) -> Disposition {
    Disposition::Exclude(class)
}

fn blocked(reasons: &[PathBlockReason]) -> Disposition {
    Disposition::Block(reasons.to_vec())
}

// -- classify --

#[test]
fn the_outbox_and_the_product_directory_are_excluded_whatever_the_path_is() {
    assert_eq!(PRODUCT_DIRECTORY, ".omnifrons");
    let policy = policy();
    for facts in [
        file(".omnifrons/outbox/run-1/report.md"),
        PathFacts {
            status: PathStatus::Ignored,
            ..file(".omnifrons/outbox/x")
        },
        untracked(".omnifrons/outbox/x", true),
    ] {
        assert_eq!(classify(&facts, &policy), excluded(ExclusionClass::Outbox));
    }
    assert_eq!(
        classify(&file(".omnifrons/catalog.json"), &policy),
        excluded(ExclusionClass::ProductDirectory)
    );
    let custom = CandidatePolicy::new(OutboxPath::new("build/out").expect("valid"));
    assert_eq!(
        classify(&file("build/out/a/b.bin"), &custom),
        excluded(ExclusionClass::Outbox)
    );
    assert_eq!(
        classify(&file("build/outer.txt"), &custom),
        Disposition::Include
    );
    for text in [".omnifronsx/a", "sub/.omnifrons/x", "build/out"] {
        assert_eq!(
            classify(&file(text), &policy),
            Disposition::Include,
            "{text}"
        );
    }
}

#[test]
fn a_root_outbox_holds_every_path() {
    // `validate_outbox_declaration` resolves a declaration with no named
    // component to the project root itself, so every path is under it.
    for declared in [".", "./", "./."] {
        let root = CandidatePolicy::new(OutboxPath::new(declared).expect("valid"));
        for facts in [
            file("README.md"),
            file("src/lib.rs"),
            file(".omnifrons/catalog.json"),
            untracked("notes.txt", true),
            PathFacts {
                status: PathStatus::Tracked(ChangeKind::Deleted),
                ..file("old.txt")
            },
        ] {
            assert_eq!(
                classify(&facts, &root),
                excluded(ExclusionClass::Outbox),
                "{declared:?} {}",
                facts.path
            );
        }
    }
    // A leading `./` before a named component still counts for nothing.
    let nested = CandidatePolicy::new(OutboxPath::new("./build/out").expect("valid"));
    assert_eq!(
        classify(&file("build/out/a.bin"), &nested),
        excluded(ExclusionClass::Outbox)
    );
    assert_eq!(
        classify(&file("build/outer.txt"), &nested),
        Disposition::Include
    );
}

#[test]
fn ignored_files_are_excluded_and_cannot_be_opted_in() {
    let facts = PathFacts {
        status: PathStatus::Ignored,
        selected: true,
        ..file(".env")
    };
    assert_eq!(
        classify(&facts, &policy()),
        excluded(ExclusionClass::Ignored)
    );
}

#[test]
fn a_tracked_deletion_is_included_whatever_the_file_was() {
    for text in [".env", "big.iso", "id_rsa"] {
        let facts = PathFacts {
            status: PathStatus::Tracked(ChangeKind::Deleted),
            kind: PathKind::File { content: None },
            size: DEFAULT_MAX_FILE_BYTES + 1,
            ..file(text)
        };
        assert_eq!(classify(&facts, &policy()), Disposition::Include, "{text}");
    }
}

#[test]
fn special_files_are_excluded() {
    let facts = PathFacts {
        kind: PathKind::Special,
        ..untracked("run/socket", true)
    };
    assert_eq!(
        classify(&facts, &policy()),
        excluded(ExclusionClass::SpecialFile)
    );
}

#[test]
fn untracked_files_travel_only_when_selected() {
    assert_eq!(
        classify(&untracked("notes.md", false), &policy()),
        excluded(ExclusionClass::UntrackedNotSelected)
    );
    assert_eq!(
        classify(&untracked("notes.md", true), &policy()),
        Disposition::Include
    );
    // Not selected: nothing travels, so nothing blocks.
    for facts in [
        untracked(".env", false),
        PathFacts {
            kind: PathKind::NestedRepository,
            ..untracked("vendor/lib", false)
        },
        PathFacts {
            size: DEFAULT_MAX_FILE_BYTES + 1,
            ..untracked("big.iso", false)
        },
    ] {
        assert_eq!(
            classify(&facts, &policy()),
            excluded(ExclusionClass::UntrackedNotSelected)
        );
    }
}

#[test]
fn binary_files_need_the_same_opt_in_as_untracked_ones() {
    let binary = PathFacts {
        kind: PathKind::File {
            content: Some(ContentScan::Binary),
        },
        ..file("logo.png")
    };
    assert_eq!(
        classify(&binary, &policy()),
        excluded(ExclusionClass::BinaryNotSelected)
    );
    let selected = PathFacts {
        selected: true,
        ..binary.clone()
    };
    assert_eq!(classify(&selected, &policy()), Disposition::Include);
    let untracked_binary = PathFacts {
        status: PathStatus::Untracked,
        ..selected
    };
    assert_eq!(classify(&untracked_binary, &policy()), Disposition::Include);
}

#[test]
fn every_block_on_an_included_path_is_reported_in_a_fixed_order() {
    let policy = policy();
    let cases = [
        (
            PathFacts {
                kind: PathKind::NestedRepository,
                ..untracked("vendor/lib", true)
            },
            vec![PathBlockReason::NestedRepository],
        ),
        (
            PathFacts {
                kind: PathKind::Submodule {
                    dirty: true,
                    pointer_verified_reachable: false,
                },
                ..file("deps/sub")
            },
            vec![
                PathBlockReason::DirtySubmodule,
                PathBlockReason::UnreachableSubmodulePointer,
            ],
        ),
        (
            PathFacts {
                kind: PathKind::Symlink {
                    escapes_root: true,
                    target_included: false,
                },
                ..file("link")
            },
            vec![PathBlockReason::SymlinkEscapesRoot],
        ),
        (
            PathFacts {
                kind: PathKind::Symlink {
                    escapes_root: false,
                    target_included: false,
                },
                ..file("dangling")
            },
            vec![PathBlockReason::SymlinkTargetNotIncluded],
        ),
        (
            PathFacts {
                filter: Some(FilterFinding::LfsPointer),
                ..file("model.bin")
            },
            vec![PathBlockReason::LfsPointer],
        ),
        (
            PathFacts {
                filter: Some(FilterFinding::Filter),
                ..file("crypt.txt")
            },
            vec![PathBlockReason::Filter],
        ),
        (
            file("config/.env"),
            vec![PathBlockReason::SuspectedSecret(
                SecretRule::CredentialPath(CredentialPathRule::DotEnv),
            )],
        ),
        (
            PathFacts {
                kind: PathKind::File {
                    content: Some(ContentScan::SecretShaped),
                },
                ..file("src/config.rs")
            },
            vec![PathBlockReason::SuspectedSecret(
                SecretRule::SecretShapedContent,
            )],
        ),
        (
            PathFacts {
                kind: PathKind::File { content: None },
                ..file("unread.txt")
            },
            vec![PathBlockReason::ContentNotScanned],
        ),
        (
            PathFacts {
                size: DEFAULT_MAX_FILE_BYTES + 1,
                ..file("big.txt")
            },
            vec![PathBlockReason::Oversized {
                size: DEFAULT_MAX_FILE_BYTES + 1,
                limit: DEFAULT_MAX_FILE_BYTES,
            }],
        ),
    ];
    for (facts, reasons) in cases {
        assert_eq!(
            classify(&facts, &policy),
            blocked(&reasons),
            "{}",
            facts.path
        );
    }
}

#[test]
fn several_blocks_on_one_path_are_all_reported_in_order() {
    let facts = PathFacts {
        kind: PathKind::File {
            content: Some(ContentScan::SecretShaped),
        },
        filter: Some(FilterFinding::LfsPointer),
        size: DEFAULT_MAX_FILE_BYTES + 1,
        ..file("cert.pem")
    };
    assert_eq!(
        classify(&facts, &policy()),
        blocked(&[
            PathBlockReason::LfsPointer,
            PathBlockReason::SuspectedSecret(SecretRule::CredentialPath(
                CredentialPathRule::KeyMaterial,
            )),
            PathBlockReason::SuspectedSecret(SecretRule::SecretShapedContent),
            PathBlockReason::Oversized {
                size: DEFAULT_MAX_FILE_BYTES + 1,
                limit: DEFAULT_MAX_FILE_BYTES,
            },
        ])
    );
}

/// A link's target is read lexically from the link's directory: a path
/// below the root, the root itself, or out of it.
#[test]
fn a_link_target_names_a_path_the_root_or_escapes() {
    for (link, target, expected) in [
        ("link", "a.txt", LinkTarget::Path(path("a.txt"))),
        ("dir/link", "../a.txt", LinkTarget::Path(path("a.txt"))),
        (
            "dir/link",
            "./sub/../b/c",
            LinkTarget::Path(path("dir/b/c")),
        ),
        ("dir/link", "sub/", LinkTarget::Path(path("dir/sub"))),
        ("dir/link", "..", LinkTarget::Root),
        ("link", ".", LinkTarget::Root),
        ("link", "../a.txt", LinkTarget::Escapes),
        ("dir/link", "../../a.txt", LinkTarget::Escapes),
        ("link", "/etc/passwd", LinkTarget::Escapes),
        ("link", "C:/x", LinkTarget::Escapes),
        ("link", "a\\b", LinkTarget::Escapes),
        ("link", "", LinkTarget::Escapes),
    ] {
        assert_eq!(
            link_target(&path(link), target),
            expected,
            "{link} -> {target}"
        );
    }
}

#[test]
fn clean_submodule_pointers_internal_links_and_files_at_the_limit_are_included() {
    let policy = policy();
    for facts in [
        PathFacts {
            kind: PathKind::Submodule {
                dirty: false,
                pointer_verified_reachable: true,
            },
            ..file("deps/sub")
        },
        PathFacts {
            kind: PathKind::Symlink {
                escapes_root: false,
                target_included: true,
            },
            ..file("link")
        },
        PathFacts {
            size: DEFAULT_MAX_FILE_BYTES,
            ..file("exact.txt")
        },
    ] {
        assert_eq!(
            classify(&facts, &policy),
            Disposition::Include,
            "{}",
            facts.path
        );
    }
    assert_eq!(DEFAULT_MAX_FILE_BYTES, 5 * 1024 * 1024);
    let tight = policy.clone().with_max_file_bytes(9);
    assert_eq!(tight.max_file_bytes(), 9);
    assert_eq!(
        classify(&file("a.txt"), &tight),
        blocked(&[PathBlockReason::Oversized { size: 10, limit: 9 }])
    );
}

#[test]
fn classes_and_reasons_have_stable_tokens() {
    for (class, token) in [
        (ExclusionClass::Ignored, "ignored"),
        (ExclusionClass::Outbox, "outbox"),
        (ExclusionClass::ProductDirectory, "product-directory"),
        (
            ExclusionClass::UntrackedNotSelected,
            "untracked-not-selected",
        ),
        (ExclusionClass::BinaryNotSelected, "binary-not-selected"),
        (ExclusionClass::SpecialFile, "special-file"),
    ] {
        assert_eq!(class.as_str(), token);
        assert_eq!(ExclusionClass::parse(token), Some(class));
    }
    for (reason, token) in [
        (PathBlockReason::NestedRepository, "nested-repository"),
        (PathBlockReason::DirtySubmodule, "dirty-submodule"),
        (
            PathBlockReason::UnreachableSubmodulePointer,
            "unreachable-submodule-pointer",
        ),
        (PathBlockReason::SymlinkEscapesRoot, "symlink-escapes-root"),
        (
            PathBlockReason::SymlinkTargetNotIncluded,
            "symlink-target-not-included",
        ),
        (PathBlockReason::LfsPointer, "lfs"),
        (PathBlockReason::Filter, "filter"),
        (
            PathBlockReason::Oversized { size: 2, limit: 1 },
            "oversized",
        ),
        (
            PathBlockReason::SuspectedSecret(SecretRule::SecretShapedContent),
            "suspected-secret",
        ),
        (PathBlockReason::ContentNotScanned, "content-not-scanned"),
    ] {
        assert_eq!(reason.as_str(), token);
    }
    assert_eq!(
        SecretRule::SecretShapedContent.as_str(),
        "secret-shaped-content"
    );
    assert_eq!(
        SecretRule::CredentialPath(CredentialPathRule::SshPrivateKey).as_str(),
        "ssh-private-key"
    );
    for (state, token) in [
        (DivergentState::Merge, "merge"),
        (DivergentState::Rebase, "rebase"),
        (DivergentState::CherryPick, "cherry-pick"),
        (DivergentState::Revert, "revert"),
        (DivergentState::Bisect, "bisect"),
        (DivergentState::ConflictedIndex, "conflicted-index"),
    ] {
        assert_eq!(state.as_str(), token);
        assert_eq!(DivergentState::parse(token), Some(state));
    }
    for (block, token) in [
        (RepositoryBlock::NoHead, "no-head"),
        (RepositoryBlock::NoUpstream, "no-upstream"),
        (
            RepositoryBlock::Divergent(DivergentState::Merge),
            "divergent-state",
        ),
        (
            RepositoryBlock::UnrepresentablePaths { count: 2 },
            "unrepresentable-paths",
        ),
    ] {
        assert_eq!(block.as_str(), token);
    }
}

// -- Preview and approval --

fn handoff() -> HandoffId {
    HandoffId::new(1_796_121_000, [7; 8]).expect("valid")
}

fn digest(byte: u8) -> ManifestDigest {
    ManifestDigest::from_hex(&format!("{byte:02x}").repeat(32)).expect("valid")
}

fn regular(size: u64) -> Content {
    Content {
        mode: FileMode::Regular,
        object: oid(BLOB),
        size,
        binary: false,
    }
}

fn manifest() -> Manifest {
    let entries = vec![
        ManifestEntry::new(
            path("src/lib.rs"),
            Origin::Tracked,
            Change::Modified(regular(3)),
        )
        .expect("valid"),
        ManifestEntry::new(path("gone.txt"), Origin::Tracked, Change::Deleted).expect("valid"),
        ManifestEntry::new(
            path("notes.md"),
            Origin::SelectedUntracked,
            Change::Added(regular(4)),
        )
        .expect("valid"),
        ManifestEntry::new(path("new.rs"), Origin::Tracked, Change::Added(regular(5)))
            .expect("valid"),
    ];
    Manifest::new(oid(BASE), oid(TREE), entries).expect("valid")
}

fn parts() -> PreviewParts {
    PreviewParts {
        handoff: handoff(),
        candidate: Some((manifest(), digest(1))),
        exclusions: vec![
            Exclusion {
                path: path("target/x"),
                class: ExclusionClass::Ignored,
            },
            Exclusion {
                path: path("draft.md"),
                class: ExclusionClass::UntrackedNotSelected,
            },
        ],
        path_blocks: Vec::new(),
        repository_blocks: Vec::new(),
    }
}

fn names<'a>(entries: impl IntoIterator<Item = &'a ManifestEntry>) -> Vec<&'a str> {
    entries.into_iter().map(|e| e.path().as_str()).collect()
}

#[test]
fn the_preview_exposes_every_change_class_exclusion_and_block() {
    let preview = Preview::new(PreviewParts {
        path_blocks: vec![PathBlock {
            path: path("id_rsa"),
            reasons: vec![PathBlockReason::SuspectedSecret(
                SecretRule::CredentialPath(CredentialPathRule::SshPrivateKey),
            )],
        }],
        repository_blocks: vec![RepositoryBlock::NoUpstream],
        ..parts()
    })
    .expect("a consistent preview");
    assert_eq!(preview.handoff(), &handoff());
    assert_eq!(preview.manifest(), Some(&manifest()));
    assert_eq!(preview.manifest_digest(), Some(&digest(1)));
    assert_eq!(names(preview.tracked_changes()), ["new.rs", "src/lib.rs"]);
    assert_eq!(names(preview.deletions()), ["gone.txt"]);
    assert_eq!(names(preview.selected_untracked()), ["notes.md"]);
    let excluded: Vec<(&str, ExclusionClass)> = preview
        .exclusions()
        .iter()
        .map(|e| (e.path.as_str(), e.class))
        .collect();
    assert_eq!(
        excluded,
        [
            ("draft.md", ExclusionClass::UntrackedNotSelected),
            ("target/x", ExclusionClass::Ignored)
        ]
    );
    assert_eq!(preview.path_blocks().len(), 1);
    assert_eq!(preview.repository_blocks(), &[RepositoryBlock::NoUpstream]);
    assert!(preview.is_blocked());
}

#[test]
fn approval_binds_the_handoff_base_tree_and_manifest_digest_only_with_zero_blocks() {
    let preview = Preview::new(parts()).expect("consistent");
    assert!(!preview.is_blocked());
    let binding = preview.approve().expect("approvable");
    assert_eq!(binding.handoff(), &handoff());
    assert_eq!(binding.base(), &oid(BASE));
    assert_eq!(binding.tree(), &oid(TREE));
    assert_eq!(binding.manifest(), &digest(1));
    assert_eq!(preview.binding(), Some(binding.clone()));
    assert_eq!(
        binding,
        ApprovalBinding::new(handoff(), oid(BASE), oid(TREE), digest(1))
    );

    let path_blocked = Preview::new(PreviewParts {
        path_blocks: vec![PathBlock {
            path: path("big.bin"),
            reasons: vec![PathBlockReason::ContentNotScanned],
        }],
        ..parts()
    })
    .expect("consistent");
    assert_eq!(
        path_blocked.approve(),
        Err(NotApprovable::Blocked {
            paths: 1,
            repository: 0
        })
    );
    assert!(
        path_blocked.binding().is_some(),
        "drift can still be checked"
    );
    let divergent = Preview::new(PreviewParts {
        candidate: None,
        repository_blocks: vec![
            RepositoryBlock::NoHead,
            RepositoryBlock::Divergent(DivergentState::Rebase),
        ],
        ..parts()
    })
    .expect("consistent");
    assert_eq!(
        divergent.approve(),
        Err(NotApprovable::Blocked {
            paths: 0,
            repository: 2
        })
    );
    assert_eq!(divergent.binding(), None);
    let empty = Preview::new(PreviewParts {
        candidate: None,
        ..parts()
    })
    .expect("consistent");
    assert_eq!(empty.approve(), Err(NotApprovable::NoCandidate));
}

#[test]
fn a_preview_that_puts_one_path_in_two_places_or_blocks_without_a_reason_is_refused() {
    let twice = PreviewParts {
        exclusions: vec![Exclusion {
            path: path("notes.md"),
            class: ExclusionClass::Ignored,
        }],
        ..parts()
    };
    assert_eq!(
        Preview::new(twice),
        Err(PreviewError::DuplicatePath(path("notes.md")))
    );
    let blocked_and_excluded = PreviewParts {
        path_blocks: vec![PathBlock {
            path: path("draft.md"),
            reasons: vec![PathBlockReason::Filter],
        }],
        ..parts()
    };
    assert_eq!(
        Preview::new(blocked_and_excluded),
        Err(PreviewError::DuplicatePath(path("draft.md")))
    );
    let no_reason = PreviewParts {
        path_blocks: vec![PathBlock {
            path: path("x"),
            reasons: Vec::new(),
        }],
        ..parts()
    };
    assert_eq!(
        Preview::new(no_reason),
        Err(PreviewError::NoReasons(path("x")))
    );
}

#[test]
fn a_rebuilt_candidate_whose_binding_differs_needs_a_new_approval() {
    let approved = ApprovalBinding::new(handoff(), oid(BASE), oid(TREE), digest(1));
    assert_eq!(approved.check(&approved.clone()), Ok(()));
    let rebuilt = ApprovalBinding::new(handoff(), oid(BASE), oid(BLOB), digest(2));
    let drift = approved
        .check(&rebuilt)
        .expect_err("the tree and digest moved");
    assert_eq!(drift.changed(), [BindingPart::Tree, BindingPart::Manifest]);
    assert_eq!(
        drift.to_string(),
        "the candidate changed after approval; it needs a new preview and approval"
    );
    let moved = ApprovalBinding::new(
        HandoffId::new(1, [0; 8]).expect("valid"),
        oid(TREE),
        oid(TREE),
        digest(1),
    );
    assert_eq!(
        approved
            .check(&moved)
            .map_err(|drift| drift.changed().to_vec()),
        Err(vec![BindingPart::Handoff, BindingPart::Base])
    );
}
