//! Repository-relative paths, manifest entries, and the manifest's
//! canonical bytes and strict decoder.

use omnifrons_domain::handoff::FramingError;
use omnifrons_domain::handoff::ids::GitObjectId;
use omnifrons_domain::handoff::manifest::{
    Change, ChangeKind, Content, FileMode, Manifest, ManifestEntry, ManifestError, Origin,
    RepoPath, RepoPathError, ValidationBudget,
};
use omnifrons_domain::switch_checkpoint::PathError;

const BASE: &str = "1111111111111111111111111111111111111111";
const TREE: &str = "2222222222222222222222222222222222222222";
const BLOB_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const BLOB_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const BLOB_256: &str = "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc";

fn oid(text: &str) -> GitObjectId {
    GitObjectId::parse(text).expect("a valid object id")
}

fn path(text: &str) -> RepoPath {
    RepoPath::new(text).expect("a valid path")
}

fn content(mode: FileMode, blob: &str, size: u64, binary: bool) -> Content {
    Content {
        mode,
        object: oid(blob),
        size,
        binary,
    }
}

fn entry(text: &str, origin: Origin, change: Change) -> ManifestEntry {
    ManifestEntry::new(path(text), origin, change).expect("a valid entry")
}

/// One `key=<byte length>:<value>\n` record.
fn rec(key: &str, value: &str) -> String {
    format!("{key}={}:{value}\n", value.len())
}

fn sample_entries() -> Vec<ManifestEntry> {
    vec![
        entry(
            "run.sh",
            Origin::Tracked,
            Change::Modified(content(FileMode::Executable, BLOB_B, 3, true)),
        ),
        entry("old.txt", Origin::Tracked, Change::Deleted),
        entry(
            "notes/new file.md",
            Origin::SelectedUntracked,
            Change::Added(content(FileMode::Regular, BLOB_A, 12, false)),
        ),
    ]
}

fn sample() -> Manifest {
    Manifest::new(oid(BASE), oid(TREE), sample_entries()).expect("a valid manifest")
}

fn sample_text() -> String {
    [
        rec("schema", "omnifrons.handoff-manifest/1.0"),
        rec("base", BASE),
        rec("tree", TREE),
        rec(
            "entry",
            &format!("added untracked 100644 {BLOB_A} 12 text notes/new file.md"),
        ),
        rec("entry", "deleted tracked old.txt"),
        rec(
            "entry",
            &format!("modified tracked 100755 {BLOB_B} 3 binary run.sh"),
        ),
    ]
    .concat()
}

// -- RepoPath --

#[test]
fn a_repository_relative_path_is_slash_separated_and_normalized() {
    for text in [
        "a",
        "src/main.rs",
        "dir with space/f.txt",
        ".github/workflows/ci.yml",
        ".gitignore",
        ".gitmodules",
        "docs/café.md",
        "a/.gitkeep",
    ] {
        let repo_path = path(text);
        assert_eq!(repo_path.as_str(), text);
        assert_eq!(repo_path.to_string(), text);
    }
}

#[test]
fn a_path_that_is_not_normalized_repository_relative_and_safe_to_show_is_refused() {
    for (text, error) in [
        ("", PathError::Empty),
        ("/abs", PathError::Absolute),
        ("C:/x", PathError::Absolute),
        ("a\\b", PathError::Backslash),
        ("a//b", PathError::EmptyComponent),
        ("a/", PathError::EmptyComponent),
        ("a/./b", PathError::DotComponent),
        ("../a", PathError::DotComponent),
        ("a\nb", PathError::ControlCharacter),
    ] {
        assert_eq!(
            RepoPath::new(text),
            Err(RepoPathError::Path(error)),
            "{text:?}"
        );
    }
    for text in ["a\u{202e}b", "a\u{2028}b", "a\u{2066}b"] {
        assert_eq!(RepoPath::new(text), Err(RepoPathError::Unsafe), "{text:?}");
    }
    for text in [".git", ".git/config", "sub/.GIT/x", "a/.Git"] {
        assert_eq!(
            RepoPath::new(text),
            Err(RepoPathError::GitDirectory),
            "{text:?}"
        );
    }
    let long = "a".repeat(RepoPath::MAX_BYTES + 1);
    assert_eq!(RepoPath::new(long), Err(RepoPathError::TooLong));
    assert!(RepoPath::new("a".repeat(RepoPath::MAX_BYTES)).is_ok());
}

// -- ManifestEntry --

#[test]
fn an_entry_reports_its_change_kind_origin_and_content() {
    let added = content(FileMode::Regular, BLOB_A, 12, false);
    let entry = entry("a.txt", Origin::Tracked, Change::Added(added.clone()));
    assert_eq!(entry.path(), &path("a.txt"));
    assert_eq!(entry.origin(), Origin::Tracked);
    assert_eq!(entry.kind(), ChangeKind::Added);
    assert_eq!(entry.content(), Some(&added));
    let gone = ManifestEntry::new(path("b"), Origin::Tracked, Change::Deleted).expect("valid");
    assert_eq!(gone.kind(), ChangeKind::Deleted);
    assert_eq!(gone.content(), None);
    let retyped = Change::TypeChange(content(FileMode::Symlink, BLOB_B, 4, false));
    assert_eq!(
        ManifestEntry::new(path("c"), Origin::Tracked, retyped)
            .expect("valid")
            .kind(),
        ChangeKind::TypeChange
    );
}

#[test]
fn a_selected_untracked_entry_can_only_be_an_addition() {
    for change in [
        Change::Modified(content(FileMode::Regular, BLOB_A, 1, false)),
        Change::TypeChange(content(FileMode::Regular, BLOB_A, 1, false)),
        Change::Deleted,
    ] {
        assert_eq!(
            ManifestEntry::new(path("x"), Origin::SelectedUntracked, change),
            Err(ManifestError::UntrackedNotAdded)
        );
    }
}

#[test]
fn modes_kinds_and_origins_have_stable_tokens() {
    for (mode, token) in [
        (FileMode::Regular, "100644"),
        (FileMode::Executable, "100755"),
        (FileMode::Symlink, "120000"),
        (FileMode::Gitlink, "160000"),
    ] {
        assert_eq!(mode.as_str(), token);
        assert_eq!(FileMode::parse(token), Some(mode));
    }
    assert_eq!(FileMode::parse("040000"), None);
    for (kind, token) in [
        (ChangeKind::Added, "added"),
        (ChangeKind::Modified, "modified"),
        (ChangeKind::Deleted, "deleted"),
        (ChangeKind::TypeChange, "type-change"),
    ] {
        assert_eq!(kind.as_str(), token);
        assert_eq!(ChangeKind::parse(token), Some(kind));
    }
    for (origin, token) in [
        (Origin::Tracked, "tracked"),
        (Origin::SelectedUntracked, "untracked"),
    ] {
        assert_eq!(origin.as_str(), token);
        assert_eq!(Origin::parse(token), Some(origin));
    }
}

// -- Manifest --

#[test]
fn the_canonical_bytes_are_versioned_records_with_entries_sorted_by_path() {
    let manifest = sample();
    assert_eq!(manifest.base(), &oid(BASE));
    assert_eq!(manifest.tree(), &oid(TREE));
    let paths: Vec<&str> = manifest
        .entries()
        .iter()
        .map(|e| e.path().as_str())
        .collect();
    assert_eq!(paths, ["notes/new file.md", "old.txt", "run.sh"]);
    assert_eq!(manifest.minor(), Manifest::MINOR);
    assert_eq!(
        String::from_utf8(manifest.canonical_bytes()),
        Ok(sample_text())
    );
    let mut reversed = sample_entries();
    reversed.reverse();
    let again = Manifest::new(oid(BASE), oid(TREE), reversed).expect("valid");
    assert_eq!(again.canonical_bytes(), manifest.canonical_bytes());
    let empty = Manifest::new(oid(BASE), oid(TREE), Vec::new()).expect("no changes is valid");
    assert_eq!(
        String::from_utf8(empty.canonical_bytes()),
        Ok([
            rec("schema", "omnifrons.handoff-manifest/1.0"),
            rec("base", BASE),
            rec("tree", TREE)
        ]
        .concat())
    );
}

#[test]
fn a_manifest_refuses_a_duplicate_path_mixed_object_formats_and_too_many_entries() {
    let mut entries = sample_entries();
    entries.push(entry("old.txt", Origin::Tracked, Change::Deleted));
    assert_eq!(
        Manifest::new(oid(BASE), oid(TREE), entries),
        Err(ManifestError::DuplicatePath(path("old.txt")))
    );
    let sha256_blob = entry(
        "x",
        Origin::Tracked,
        Change::Added(content(FileMode::Regular, BLOB_256, 1, false)),
    );
    assert_eq!(
        Manifest::new(oid(BASE), oid(TREE), vec![sha256_blob]),
        Err(ManifestError::MixedObjectFormats)
    );
    assert_eq!(
        Manifest::new(oid(BASE), oid(BLOB_256), Vec::new()),
        Err(ManifestError::MixedObjectFormats)
    );
    let many: Vec<ManifestEntry> = (0..=Manifest::MAX_ENTRIES)
        .map(|n| entry(&format!("f{n}"), Origin::Tracked, Change::Deleted))
        .collect();
    assert_eq!(
        Manifest::new(oid(BASE), oid(TREE), many),
        Err(ManifestError::TooManyEntries)
    );
}

/// A receiver reads at most 10,000 files and 256 MiB to validate one
/// handoff; deletions and submodule pointers read nothing.
#[test]
fn a_manifest_over_the_validation_budget_is_refused() {
    let file = |n: usize, size: u64| {
        entry(
            &format!("f/{n:05}"),
            Origin::Tracked,
            Change::Added(content(FileMode::Regular, BLOB_A, size, false)),
        )
    };
    let at_limit: Vec<ManifestEntry> = (0..Manifest::MAX_VALIDATED_FILES)
        .map(|n| file(n, 1))
        .chain([
            entry("gone.txt", Origin::Tracked, Change::Deleted),
            entry(
                "sub",
                Origin::Tracked,
                Change::Added(content(FileMode::Gitlink, BLOB_B, 0, false)),
            ),
        ])
        .collect();
    let manifest = Manifest::new(oid(BASE), oid(TREE), at_limit.clone()).expect("manifest");
    assert_eq!(manifest.check_validation_budget(), Ok(()));
    let mut over = at_limit;
    over.push(file(Manifest::MAX_VALIDATED_FILES, 1));
    let manifest = Manifest::new(oid(BASE), oid(TREE), over).expect("manifest");
    assert_eq!(
        manifest.check_validation_budget(),
        Err(ManifestError::OverValidationBudget)
    );
    let half = Manifest::MAX_VALIDATED_BYTES / 2;
    let heavy = vec![file(0, half), file(1, half), file(2, 1)];
    let manifest = Manifest::new(oid(BASE), oid(TREE), heavy).expect("manifest");
    assert_eq!(
        manifest.check_validation_budget(),
        Err(ManifestError::OverValidationBudget)
    );
    let mut budget = ValidationBudget::new();
    assert_eq!(budget.spend(half), Ok(()));
    assert_eq!(budget.bytes_left(), half);
    assert_eq!(
        budget.spend(half + 1),
        Err(ManifestError::OverValidationBudget)
    );
    assert_eq!(budget.bytes_left(), half, "a refused spend spends nothing");
}

#[test]
fn decoding_the_canonical_bytes_round_trips() {
    let manifest = sample();
    let decoded = Manifest::decode(&manifest.canonical_bytes()).expect("decodes");
    assert_eq!(decoded, manifest);
    assert_eq!(decoded.canonical_bytes(), manifest.canonical_bytes());
}

#[test]
fn a_newer_minor_decodes_and_keeps_its_unknown_fields() {
    // Same length, so the schema record's length prefix still holds.
    let text = sample_text().replace("handoff-manifest/1.0", "handoff-manifest/1.7")
        + &rec("future.field", "kept as is");
    let decoded = Manifest::decode(text.as_bytes()).expect("a newer minor decodes");
    assert_eq!(decoded.minor(), 7);
    assert_eq!(
        decoded.extra_fields(),
        &[("future.field".to_string(), "kept as is".to_string())]
    );
    assert_eq!(decoded.canonical_bytes(), text.as_bytes());
}

/// `count` records of a newer minor, each with its own key.
fn future_fields(count: usize) -> String {
    (0..count)
        .map(|n| rec(&format!("future.f{n}"), "v"))
        .collect()
}

/// A newer minor's records are kept up to `MAX_EXTRA_FIELDS`; one more is
/// refused rather than copied into the manifest.
#[test]
fn a_newer_minor_keeps_at_most_the_bounded_number_of_unknown_fields() {
    let header = rec("schema", "omnifrons.handoff-manifest/1.7")
        + &rec("base", BASE)
        + &rec("tree", TREE)
        + &rec("entry", "deleted tracked old.txt");
    let at_bound = header.clone() + &future_fields(Manifest::MAX_EXTRA_FIELDS);
    let decoded = Manifest::decode(at_bound.as_bytes()).expect("the bound decodes");
    assert_eq!(decoded.extra_fields().len(), Manifest::MAX_EXTRA_FIELDS);
    assert_eq!(decoded.canonical_bytes(), at_bound.as_bytes());
    let over = header + &future_fields(Manifest::MAX_EXTRA_FIELDS + 1);
    assert_eq!(
        Manifest::decode(over.as_bytes()),
        Err(ManifestError::TooManyExtraFields)
    );
}

/// A remote's manifest of tiny unknown records (`x=0:\n`) is refused once
/// it passes `MAX_RECORDS`, before the excess is materialized; a manifest
/// at its entry and field bounds still decodes, and one entry more is
/// still `TooManyEntries`.
#[test]
fn a_manifest_over_the_record_bound_is_refused_before_it_is_materialized() {
    assert_eq!(
        Manifest::MAX_RECORDS,
        3 + Manifest::MAX_ENTRIES + Manifest::MAX_EXTRA_FIELDS
    );
    let header =
        rec("schema", "omnifrons.handoff-manifest/1.7") + &rec("base", BASE) + &rec("tree", TREE);
    let tiny = header.clone() + &"x=0:\n".repeat(Manifest::MAX_RECORDS - 3 + 1);
    assert_eq!(
        Manifest::decode(tiny.as_bytes()),
        Err(ManifestError::Framing(FramingError::TooManyRecords))
    );

    let entries: String = (0..Manifest::MAX_ENTRIES)
        .map(|n| rec("entry", &format!("deleted tracked f{n:06}")))
        .collect();
    let at_bound = header.clone() + &entries + &future_fields(Manifest::MAX_EXTRA_FIELDS);
    let decoded = Manifest::decode(at_bound.as_bytes()).expect("every bound at once decodes");
    assert_eq!(decoded.entries().len(), Manifest::MAX_ENTRIES);
    assert_eq!(decoded.extra_fields().len(), Manifest::MAX_EXTRA_FIELDS);
    assert_eq!(decoded.canonical_bytes(), at_bound.as_bytes());

    let over_entries = header + &entries + &rec("entry", "deleted tracked g");
    assert_eq!(
        Manifest::decode(over_entries.as_bytes()),
        Err(ManifestError::TooManyEntries)
    );
}

#[test]
fn records_out_of_canonical_order_are_refused_since_re_encoding_would_change_the_digest() {
    let schema = rec("schema", "omnifrons.handoff-manifest/1.7");
    let (base, tree) = (rec("base", BASE), rec("tree", TREE));
    let entry = rec("entry", "deleted tracked old.txt");
    let extra = rec("future.field", "kept as is");
    for records in [
        [&schema, &base, &tree, &extra, &entry],
        [&schema, &extra, &base, &tree, &entry],
        [&schema, &tree, &base, &entry, &extra],
        [&schema, &base, &entry, &tree, &extra],
    ] {
        let text: String = records.into_iter().cloned().collect();
        assert_eq!(
            Manifest::decode(text.as_bytes()),
            Err(ManifestError::OutOfOrder),
            "{text}"
        );
    }
    let canonical = [schema, base, tree, entry, extra].concat();
    let decoded = Manifest::decode(canonical.as_bytes()).expect("canonical order decodes");
    assert_eq!(decoded.canonical_bytes(), canonical.as_bytes());
}

#[test]
fn an_unknown_major_is_refused() {
    let text = sample_text().replace("handoff-manifest/1.0", "handoff-manifest/2.0");
    assert_eq!(
        Manifest::decode(text.as_bytes()),
        Err(ManifestError::UnsupportedMajor(2))
    );
}

#[test]
fn a_malformed_manifest_is_refused_with_the_rule_it_breaks() {
    let schema = rec("schema", "omnifrons.handoff-manifest/1.0");
    let base = rec("base", BASE);
    let tree = rec("tree", TREE);
    let deleted = |p: &str| rec("entry", &format!("deleted tracked {p}"));
    for (text, error) in [
        (
            base.clone() + &schema + &tree,
            ManifestError::MissingField("schema"),
        ),
        (schema.clone() + &tree, ManifestError::MissingField("base")),
        (schema.clone() + &base, ManifestError::MissingField("tree")),
        (
            schema.clone() + &base + &base + &tree,
            ManifestError::DuplicateField("base"),
        ),
        (
            schema.clone() + &base + &tree + &deleted("b") + &deleted("a"),
            ManifestError::Unsorted,
        ),
        (
            schema.clone() + &base + &tree + &deleted("a") + &deleted("a"),
            ManifestError::Unsorted,
        ),
        (
            schema.clone() + &base + &tree + &rec("entry", "deleted untracked a"),
            ManifestError::UntrackedNotAdded,
        ),
        (
            schema.clone() + &base + &tree + &rec("entry", "added tracked 100644 x 1 text a"),
            ManifestError::InvalidValue("entry"),
        ),
        (
            schema.clone() + &base + &tree + &rec("entry", "deleted tracked /abs"),
            ManifestError::InvalidValue("entry"),
        ),
        (
            schema.clone()
                + &base
                + &tree
                + &rec("entry", &format!("added tracked 100644 {BLOB_A} 01 text a")),
            ManifestError::InvalidValue("entry"),
        ),
        (
            rec("schema", "omnifrons.handoff-manifest/1.00") + &base + &tree,
            ManifestError::InvalidValue("schema"),
        ),
        (
            rec("schema", "other/1.0") + &base + &tree,
            ManifestError::InvalidValue("schema"),
        ),
        (
            schema.clone() + &rec("base", "nope") + &tree,
            ManifestError::InvalidValue("base"),
        ),
        (
            schema.clone() + "base=40:x",
            ManifestError::Framing(FramingError::Truncated),
        ),
        (
            schema.clone() + "Base=1:x\n",
            ManifestError::Framing(FramingError::BadKey),
        ),
        (
            schema.clone() + "base=01:x\n",
            ManifestError::Framing(FramingError::BadLength),
        ),
        (
            schema.clone() + "base=1:xy",
            ManifestError::Framing(FramingError::MissingNewline),
        ),
    ] {
        assert_eq!(
            Manifest::decode(text.as_bytes()),
            Err(error.clone()),
            "{text:?}"
        );
    }
    assert_eq!(Manifest::decode(b"\xff"), Err(ManifestError::NotUtf8));
}
