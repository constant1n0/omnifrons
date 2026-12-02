//! The real workspace inventory (checkpoint-and-restart switching, T4):
//! `FsWorkspaceInventory` over a real directory tree, the bounded walk a
//! same-device switch takes after it stops the outgoing run and again
//! before the restart (target-architecture.md § Model and harness
//! switching, step 5: the new harness "independently validates the
//! referenced workspace state").
//!
//! Every fact here needs a real filesystem: digests of real bytes, a link
//! recorded and not followed, a mode-`000` file, a name that is not UTF-8.
//! The checks lean on unix permission bits and symlink creation, so the
//! whole file is unix-only.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use omnifrons_adapters::{FsWorkspaceInventory, Sha2Hasher};
use omnifrons_app::WorkspaceRoot;
use omnifrons_app::content_hasher::ContentHasher as _;
use omnifrons_app::workspace_inventory::{
    InventoryBounds, LINK_DIGEST_PREFIX, WorkspaceInventory as _, WorkspaceInventoryError,
};
use omnifrons_domain::executable::Sha256Digest;
use omnifrons_domain::outbox::OutboxPath;
use omnifrons_domain::switch_checkpoint::{
    Consistency, Inventory, InventoryGap, InventoryGapKind, RootRelativePath,
};

/// `sha256("abc")`, FIPS 180-2's own example.
const ABC_SHA256: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
/// `sha256("")`.
const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
/// `sha256("symlink:notes/a.txt")`, computed with `sha256sum`.
const LINK_TO_NOTES_SHA256: &str =
    "0b0c00faadd11a059ecae599d4122661ab0345c0c6426df899bc0a99951c0ceb";

/// A drop-guard temp directory.
struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "omnifrons-workspace-inventory-{}-{label}-{n}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).expect("fixture dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn workspace(&self) -> WorkspaceRoot {
        WorkspaceRoot::new(&self.0).expect("valid workspace")
    }

    /// Write `bytes` at the root-relative `relative`, creating parents.
    fn write(&self, relative: &str, bytes: &[u8]) {
        let path = self.0.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("fixture parent");
        }
        std::fs::write(path, bytes).expect("fixture file");
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Gives `path` back mode `0o755` when dropped, so a test that locked a
/// directory still lets its `TempDir` remove the tree, panic or not.
struct Unlock(PathBuf);

impl Drop for Unlock {
    fn drop(&mut self) {
        let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
    }
}

fn default_inventory() -> FsWorkspaceInventory {
    FsWorkspaceInventory::new(OutboxPath::default_path())
}

fn bounded(max_entries: usize, max_bytes: u64, max_examined: usize) -> FsWorkspaceInventory {
    FsWorkspaceInventory::with_bounds(
        OutboxPath::default_path(),
        InventoryBounds {
            max_entries,
            max_bytes,
            max_examined,
        },
    )
}

fn take(inventory: &FsWorkspaceInventory, dir: &TempDir) -> Inventory {
    inventory
        .take(&dir.workspace())
        .expect("a readable root yields an inventory")
}

/// The listed paths, in the inventory's own (sorted) order.
fn paths(inventory: &Inventory) -> Vec<&str> {
    inventory
        .entries()
        .iter()
        .map(|entry| entry.path.as_str())
        .collect()
}

/// The gap of `kind` at the root-relative `path`, or with no path.
fn gap(kind: InventoryGapKind, path: Option<&str>) -> InventoryGap {
    InventoryGap {
        kind,
        path: path.map(|text| RootRelativePath::new(text).expect("valid path")),
    }
}

fn digest(hex: &str) -> Sha256Digest {
    Sha256Digest::from_hex(hex).expect("a 64-character hex digest")
}

fn is_root_user() -> bool {
    nix::unistd::Uid::effective().is_root()
}

#[test]
fn regular_files_are_listed_with_their_real_sha256_and_size() {
    let dir = TempDir::new("regular");
    dir.write("a.txt", b"abc");
    dir.write("empty", b"");

    let inventory = take(&default_inventory(), &dir);

    assert!(inventory.is_complete(), "a small readable tree is complete");
    assert_eq!(inventory.gap(), None, "a complete inventory has no gap");
    let entries = inventory.entries();
    assert_eq!(entries.len(), 2, "one entry per regular file: {entries:?}");
    assert_eq!(entries[0].path.as_str(), "a.txt");
    assert_eq!(entries[0].digest, digest(ABC_SHA256));
    assert_eq!(entries[0].size, 3);
    assert_eq!(entries[1].path.as_str(), "empty");
    assert_eq!(entries[1].digest, digest(EMPTY_SHA256));
    assert_eq!(entries[1].size, 0);
}

#[test]
fn nested_directories_give_slash_separated_root_relative_paths() {
    let dir = TempDir::new("nested");
    dir.write("src/main.rs", b"abc");
    dir.write("src/lib/deep/mod.rs", b"");
    std::fs::create_dir_all(dir.path().join("empty/dir")).expect("empty dirs");

    let inventory = take(&default_inventory(), &dir);

    assert!(inventory.is_complete());
    assert_eq!(
        paths(&inventory),
        ["src/lib/deep/mod.rs", "src/main.rs"],
        "files only, named from the root with `/`; an empty directory lists nothing"
    );
}

#[test]
fn the_product_directory_git_metadata_and_the_declared_outbox_are_excluded() {
    let dir = TempDir::new("excluded");
    dir.write("keep.txt", b"abc");
    dir.write(".omnifrons/catalog.jsonl", b"{}");
    dir.write(".omnifrons/outbox/run-1/out.txt", b"output");
    dir.write(".git/HEAD", b"ref: refs/heads/main\n");
    dir.write(".git/objects/ab/cdef", b"object");
    dir.write("out/box/run-2/out.txt", b"output");
    dir.write("out/kept.txt", b"abc");
    // Only the top-level `.git` is Git's own metadata here; a nested one is
    // workspace content like any other.
    dir.write("vendor/.git/HEAD", b"ref: refs/heads/main\n");
    let declared = OutboxPath::new("out/box").expect("a valid outbox path");

    let inventory = take(&FsWorkspaceInventory::new(declared), &dir);

    assert!(
        inventory.is_complete(),
        "an exclusion is a rule, not a gap: the inventory stays complete"
    );
    assert_eq!(
        paths(&inventory),
        ["keep.txt", "out/kept.txt", "vendor/.git/HEAD"],
        "`.omnifrons/`, the top-level `.git/` and the declared outbox are not workspace state"
    );
}

/// A `./` in the declared outbox counts for nothing: the walk leaves out
/// the same subtree as for `out/box`.
#[test]
fn a_dot_slash_outbox_declaration_excludes_the_same_subtree() {
    let dir = TempDir::new("excluded-dot-slash");
    dir.write("keep.txt", b"abc");
    dir.write("out/box/run-2/out.txt", b"output");
    dir.write("out/kept.txt", b"abc");
    let declared = OutboxPath::new("./out/box").expect("a ./ prefix is a relative path");

    let inventory = take(&FsWorkspaceInventory::new(declared), &dir);

    assert!(inventory.is_complete(), "an exclusion is a rule, not a gap");
    assert_eq!(
        paths(&inventory),
        ["keep.txt", "out/kept.txt"],
        "`./out/box` is the outbox `out/box` names"
    );
}

/// An outbox declared as the project root (`.`) holds the whole
/// workspace, so nothing in it is workspace state.
#[test]
fn a_project_root_outbox_declaration_leaves_no_workspace_state() {
    let dir = TempDir::new("excluded-root-outbox");
    dir.write("keep.txt", b"abc");
    dir.write("run-1/out.txt", b"output");
    let declared = OutboxPath::new(".").expect("the project root is a relative path");

    let inventory = take(&FsWorkspaceInventory::new(declared), &dir);

    assert!(inventory.is_complete(), "an exclusion is a rule, not a gap");
    assert!(
        paths(&inventory).is_empty(),
        "every path lies under the outbox `.`: {:?}",
        paths(&inventory)
    );
}

/// A root outbox is known to hold everything before a single name is
/// read, so nothing the walk would meet below it can make the inventory
/// incomplete: not a name that is not UTF-8, and not a listing longer than
/// the examined bound. An incomplete inventory would leave the switch
/// `uncertain` over a workspace that has no state to check.
#[test]
fn a_project_root_outbox_is_complete_whatever_the_root_holds() {
    use std::os::unix::ffi::OsStrExt as _;
    for spelling in [".", "./"] {
        let declared = || OutboxPath::new(spelling).expect("the project root is a relative path");

        let dir = TempDir::new("root-outbox-not-utf8");
        dir.write("good.txt", b"abc");
        let bad = dir.path().join(std::ffi::OsStr::from_bytes(b"bad-\xff"));
        // APFS refuses a name that is not UTF-8; the bound case below
        // still runs there.
        if std::fs::write(&bad, b"abc").is_ok() {
            let inventory = take(&FsWorkspaceInventory::new(declared()), &dir);
            assert!(
                inventory.is_complete(),
                "a name below a root outbox {spelling:?} is not a gap: {:?}",
                inventory.gap()
            );
            assert!(paths(&inventory).is_empty());
        }

        let dir = TempDir::new("root-outbox-bound");
        for name in ["a.txt", "b.txt", "c.txt"] {
            dir.write(name, b"abc");
        }
        let inventory = FsWorkspaceInventory::with_bounds(
            declared(),
            InventoryBounds {
                max_examined: 1,
                ..InventoryBounds::DEFAULT
            },
        );
        let inventory = take(&inventory, &dir);
        assert!(
            inventory.is_complete(),
            "a root outbox {spelling:?} is never walked into a bound: {:?}",
            inventory.gap()
        );
        assert!(paths(&inventory).is_empty());
    }
}

#[test]
fn a_symlink_is_recorded_by_its_target_and_never_followed() {
    let dir = TempDir::new("links");
    let outside = TempDir::new("links-outside");
    outside.write("escape.txt", b"outside the root");
    dir.write("notes/a.txt", b"abc");
    std::os::unix::fs::symlink("notes/a.txt", dir.path().join("link-to-file"))
        .expect("relative file link");
    std::os::unix::fs::symlink(outside.path(), dir.path().join("link-outside"))
        .expect("link to a directory outside the root");

    let inventory = take(&default_inventory(), &dir);

    assert!(inventory.is_complete());
    assert_eq!(
        paths(&inventory),
        ["link-outside", "link-to-file", "notes/a.txt"],
        "each link is one entry; nothing below the outside directory is listed"
    );
    let entries = inventory.entries();
    let mut outside_preimage = LINK_DIGEST_PREFIX.to_vec();
    outside_preimage.extend_from_slice(outside.path().as_os_str().as_encoded_bytes());
    assert_eq!(
        entries[0].digest,
        Sha2Hasher::new().sha256(&outside_preimage),
        "a link's digest is `symlink:` followed by its target's bytes"
    );
    assert_eq!(entries[0].size, 0, "a link's size is 0");
    assert_eq!(entries[1].digest, digest(LINK_TO_NOTES_SHA256));
    assert_eq!(entries[1].size, 0);
    assert_eq!(entries[2].digest, digest(ABC_SHA256));
}

#[test]
fn a_fifo_is_skipped_never_opened_and_the_inventory_stays_complete() {
    let dir = TempDir::new("fifo");
    dir.write("a.txt", b"abc");
    dir.write("sub/z.txt", b"");
    for fifo in ["pipe", "sub/pipe"] {
        nix::unistd::mkfifo(&dir.path().join(fifo), nix::sys::stat::Mode::S_IRWXU)
            .expect("fixture fifo");
    }
    // The walk runs on its own thread: opening a FIFO with no writer would
    // block, and the test must then fail rather than hang.
    let root = dir.path().to_path_buf();
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let workspace = WorkspaceRoot::new(&root).expect("valid workspace");
        let _ = sender.send(default_inventory().take(&workspace));
    });
    let inventory = receiver
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("a FIFO is never opened, so the walk does not block")
        .expect("a readable root yields an inventory");

    assert!(
        inventory.is_complete(),
        "a FIFO is not workspace content, and skipping it is not a gap"
    );
    assert_eq!(
        paths(&inventory),
        ["a.txt", "sub/z.txt"],
        "the regular files around the FIFOs are all listed; the FIFOs are not"
    );
    let entries = inventory.entries();
    assert_eq!(entries[0].digest, digest(ABC_SHA256));
    assert_eq!(entries[1].digest, digest(EMPTY_SHA256));
}

#[test]
fn more_entries_than_the_cap_leave_the_inventory_incomplete() {
    let dir = TempDir::new("entry-cap");
    for name in ["a", "b", "c"] {
        dir.write(name, b"abc");
    }
    let inventory = bounded(3, u64::MAX, usize::MAX);

    let at_cap = take(&inventory, &dir);
    assert!(at_cap.is_complete(), "exactly the cap is still complete");
    assert_eq!(at_cap.entries().len(), 3);

    dir.write("d", b"abc");
    let over_cap = take(&inventory, &dir);
    assert!(
        !over_cap.is_complete(),
        "one entry past the cap stops the walk and marks it incomplete"
    );
    assert!(over_cap.entries().len() <= 3, "the cap is never exceeded");
    assert_eq!(
        over_cap.gap(),
        Some(&gap(InventoryGapKind::EntryCapReached, None))
    );
}

#[test]
fn more_bytes_than_the_budget_leave_the_inventory_incomplete() {
    let dir = TempDir::new("byte-budget");
    dir.write("six", b"123456");
    dir.write("four", b"1234");
    let inventory = bounded(usize::MAX, 10, usize::MAX);

    let at_budget = take(&inventory, &dir);
    assert!(
        at_budget.is_complete(),
        "exactly the budget is still complete"
    );
    assert_eq!(at_budget.entries().len(), 2);

    dir.write("one", b"1");
    let over_budget = take(&inventory, &dir);
    assert!(
        !over_budget.is_complete(),
        "one byte past the budget stops the walk and marks it incomplete"
    );
    let hashed: u64 = over_budget.entries().iter().map(|entry| entry.size).sum();
    assert!(hashed <= 10, "the budget is never exceeded: {hashed} bytes");
    assert_eq!(
        over_budget.gap(),
        Some(&gap(InventoryGapKind::ByteBudgetReached, None))
    );
}

#[test]
fn a_tree_of_empty_directories_past_the_examined_bound_is_incomplete() {
    let dir = TempDir::new("examined");
    for name in ["a", "b", "c", "d"] {
        std::fs::create_dir(dir.path().join(name)).expect("empty dir");
    }

    assert!(
        take(&bounded(usize::MAX, u64::MAX, 4), &dir).is_complete(),
        "exactly the examined bound is still complete"
    );
    std::fs::create_dir(dir.path().join("e")).expect("empty dir");
    let over = take(&bounded(usize::MAX, u64::MAX, 4), &dir);
    assert!(
        !over.is_complete(),
        "names the entry cap never counts still bound the walk"
    );
    assert_eq!(
        over.gap(),
        Some(&gap(InventoryGapKind::ExaminedBoundReached, None))
    );
}

/// Take the inventory of `dir` twice: two walks of one unchanged tree give
/// the same entries, completeness and gap.
fn take_twice(inventory: &FsWorkspaceInventory, dir: &TempDir) -> Inventory {
    let first = take(inventory, dir);
    assert_eq!(take(inventory, dir), first, "two walks of one tree agree");
    first
}

/// `0..count` in an order that is neither ascending nor descending: the
/// order a fixture creates its names in, so that a listing in creation
/// order, or in its reverse, is not name order either.
fn scrambled(count: usize) -> Vec<usize> {
    // 37 is prime: coprime with every count that is not a multiple of it.
    assert!(
        !count.is_multiple_of(37),
        "37 must be coprime with the count"
    );
    (0..count).map(|n| n * 37 % count).collect()
}

/// The same flat tree built twice, in two creation orders: each file
/// `f00`.. holds its own name.
fn flat_trees(label: &str, count: usize) -> [TempDir; 2] {
    let ascending = TempDir::new(&format!("{label}-ascending"));
    for n in 0..count {
        let name = format!("f{n:02}");
        ascending.write(&name, name.as_bytes());
    }
    let scrambled_tree = TempDir::new(&format!("{label}-scrambled"));
    for n in scrambled(count) {
        let name = format!("f{n:02}");
        scrambled_tree.write(&name, name.as_bytes());
    }
    [ascending, scrambled_tree]
}

/// `f00`.. up to `f<count - 1>`.
fn flat_names(count: usize) -> Vec<String> {
    (0..count).map(|n| format!("f{n:02}")).collect()
}

#[test]
fn an_entry_cap_keeps_the_first_names_in_name_order_whatever_the_listing_order() {
    let trees = flat_trees("cap-order", 64);
    let inventory = bounded(10, u64::MAX, usize::MAX);

    for tree in &trees {
        let capped = take_twice(&inventory, tree);
        assert!(!capped.is_complete());
        assert_eq!(
            paths(&capped),
            flat_names(10),
            "a directory's names are visited in name order"
        );
        assert_eq!(
            capped.gap(),
            Some(&gap(InventoryGapKind::EntryCapReached, None))
        );
    }
    assert_eq!(take(&inventory, &trees[0]), take(&inventory, &trees[1]));
}

#[test]
fn a_byte_budget_keeps_the_first_files_in_name_order_whatever_the_listing_order() {
    let trees = flat_trees("budget-order", 32);
    // Each file holds its three-byte name: the budget fits seven of them
    // and part of an eighth.
    let inventory = bounded(usize::MAX, 23, usize::MAX);

    for tree in &trees {
        let cut = take_twice(&inventory, tree);
        assert!(!cut.is_complete());
        assert_eq!(paths(&cut), flat_names(7));
        let hashed: u64 = cut.entries().iter().map(|entry| entry.size).sum();
        assert_eq!(hashed, 21, "the budget is never exceeded");
        assert_eq!(
            cut.gap(),
            Some(&gap(InventoryGapKind::ByteBudgetReached, None))
        );
    }
}

#[test]
fn subdirectories_are_walked_in_name_order_whatever_the_listing_order() {
    let count = 20;
    let ascending = TempDir::new("dir-order-ascending");
    for n in 0..count {
        ascending.write(&format!("d{n:02}/x"), b"abc");
    }
    let scrambled_tree = TempDir::new("dir-order-scrambled");
    for n in scrambled(count) {
        scrambled_tree.write(&format!("d{n:02}/x"), b"abc");
    }
    let inventory = bounded(5, u64::MAX, usize::MAX);

    for tree in [&ascending, &scrambled_tree] {
        let capped = take_twice(&inventory, tree);
        assert_eq!(
            paths(&capped),
            ["d00/x", "d01/x", "d02/x", "d03/x", "d04/x"],
            "the pending directories are listed in name order"
        );
        assert_eq!(
            capped.gap(),
            Some(&gap(InventoryGapKind::EntryCapReached, None))
        );
    }
}

#[test]
fn a_directory_is_walked_whole_before_its_next_sibling() {
    let dir = TempDir::new("depth-order");
    dir.write("a/b/deep.txt", b"abc");
    dir.write("a/c.txt", b"abc");
    dir.write("b/d.txt", b"abc");
    dir.write("z.txt", b"abc");

    // The root's files first, then `a` and everything below it, then `b`.
    for (cap, kept) in [
        (1, vec!["z.txt"]),
        (2, vec!["a/c.txt", "z.txt"]),
        (3, vec!["a/b/deep.txt", "a/c.txt", "z.txt"]),
    ] {
        let capped = take_twice(&bounded(cap, u64::MAX, usize::MAX), &dir);
        assert_eq!(paths(&capped), kept, "cap {cap}");
        assert_eq!(
            capped.gap(),
            Some(&gap(InventoryGapKind::EntryCapReached, None))
        );
    }
    assert!(take(&bounded(4, u64::MAX, usize::MAX), &dir).is_complete());
}

#[test]
fn the_first_gap_is_the_first_in_name_order_whatever_the_listing_order() {
    let count = 10;
    let ascending = TempDir::new("gap-order-ascending");
    for n in 0..count {
        ascending.write(&format!("d{n:02}/back\\slash"), b"abc");
        ascending.write(&format!("d{n:02}/good.txt"), b"abc");
    }
    let scrambled_tree = TempDir::new("gap-order-scrambled");
    for n in scrambled(count) {
        scrambled_tree.write(&format!("d{n:02}/back\\slash"), b"abc");
        scrambled_tree.write(&format!("d{n:02}/good.txt"), b"abc");
    }

    for tree in [&ascending, &scrambled_tree] {
        let inventory = take_twice(&default_inventory(), tree);
        assert!(!inventory.is_complete());
        assert_eq!(inventory.entries().len(), count, "every good file");
        assert_eq!(
            inventory.gap(),
            Some(&gap(InventoryGapKind::NameRefused, Some("d00"))),
            "the refused name of the first directory in name order"
        );
    }
}

/// The examined bound counts every name read, a listing being read whole
/// before its first name is visited. A listing with more names than the
/// bound has left stops the walk before any of them is visited: which of
/// them the platform listed first could not decide what is kept.
#[test]
fn an_examined_bound_that_cuts_a_listing_keeps_none_of_its_names() {
    let ascending = TempDir::new("examined-cut-ascending");
    let scrambled_tree = TempDir::new("examined-cut-scrambled");
    for tree in [&ascending, &scrambled_tree] {
        tree.write("z.txt", b"abc");
    }
    for n in 0..10 {
        ascending.write(&format!("a/f{n:02}"), b"abc");
    }
    for n in scrambled(10) {
        scrambled_tree.write(&format!("a/f{n:02}"), b"abc");
    }

    for tree in [&ascending, &scrambled_tree] {
        // The root's two names, then all ten of `a`'s.
        let whole = take_twice(&bounded(usize::MAX, u64::MAX, 12), tree);
        assert!(whole.is_complete(), "exactly the bound is still complete");
        assert_eq!(whole.entries().len(), 11);
        for bound in [3, 7, 11] {
            let cut = take_twice(&bounded(usize::MAX, u64::MAX, bound), tree);
            assert!(!cut.is_complete(), "bound {bound}");
            assert_eq!(paths(&cut), ["z.txt"], "bound {bound}");
            assert_eq!(
                cut.gap(),
                Some(&gap(InventoryGapKind::ExaminedBoundReached, None))
            );
        }
    }
}

/// The examined bound counts the names of every directory listed, and an
/// excluded name too, though nothing below it is listed.
#[test]
fn the_examined_bound_counts_names_across_directories_and_excluded_ones() {
    let dir = TempDir::new("examined-across");
    dir.write(".git/HEAD", b"ref: refs/heads/main\n");
    dir.write(".git/objects/ab/cdef", b"object");
    dir.write("a/x", b"abc");
    dir.write("b", b"abc");

    // `.git`, `a`, `b`, then `a/x`: four names.
    let whole = take(&bounded(usize::MAX, u64::MAX, 4), &dir);
    assert!(whole.is_complete());
    assert_eq!(paths(&whole), ["a/x", "b"]);
    let over = take(&bounded(usize::MAX, u64::MAX, 3), &dir);
    assert!(!over.is_complete());
    assert_eq!(paths(&over), ["b"]);
    assert_eq!(
        over.gap(),
        Some(&gap(InventoryGapKind::ExaminedBoundReached, None))
    );
}

#[test]
fn an_unreadable_file_leaves_the_inventory_incomplete() {
    if is_root_user() {
        // Root reads a mode-000 file, so the fact cannot be shown here.
        return;
    }
    let dir = TempDir::new("unreadable-file");
    dir.write("readable.txt", b"abc");
    dir.write("locked.txt", b"abc");
    let locked = dir.path().join("locked.txt");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("chmod 000");

    let inventory = take(&default_inventory(), &dir);

    assert!(!inventory.is_complete(), "a file it cannot read is a gap");
    assert_eq!(
        paths(&inventory),
        ["readable.txt"],
        "the walk goes on past the unreadable file and never lists it"
    );
    assert_eq!(
        inventory.gap(),
        Some(&gap(InventoryGapKind::EntryUnreadable, Some("locked.txt")))
    );
}

#[test]
fn an_unreadable_directory_leaves_the_inventory_incomplete() {
    if is_root_user() {
        return;
    }
    let dir = TempDir::new("unreadable-dir");
    dir.write("readable.txt", b"abc");
    dir.write("locked/inside.txt", b"abc");
    let locked = dir.path().join("locked");
    let _unlock = Unlock(locked.clone());
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("chmod 000");

    let inventory = take(&default_inventory(), &dir);

    assert!(
        !inventory.is_complete(),
        "a directory it cannot list is a gap"
    );
    assert_eq!(paths(&inventory), ["readable.txt"]);
    assert_eq!(
        inventory.gap(),
        Some(&gap(InventoryGapKind::DirectoryUnreadable, Some("locked")))
    );
}

#[test]
fn a_name_that_is_not_utf8_leaves_the_inventory_incomplete() {
    use std::os::unix::ffi::OsStrExt as _;
    let dir = TempDir::new("not-utf8");
    dir.write("good.txt", b"abc");
    let bad = dir.path().join(std::ffi::OsStr::from_bytes(b"bad-\xff"));
    if std::fs::write(&bad, b"abc").is_err() {
        // APFS refuses a name that is not UTF-8; there is nothing to walk.
        return;
    }

    let inventory = take(&default_inventory(), &dir);

    assert!(!inventory.is_complete(), "a name it cannot carry is a gap");
    assert_eq!(paths(&inventory), ["good.txt"]);
    assert_eq!(
        inventory.gap(),
        Some(&gap(InventoryGapKind::NameNotUtf8, None)),
        "named by its directory, the root here, never by itself"
    );
}

#[test]
fn a_name_that_is_not_utf8_below_the_root_is_named_by_its_directory() {
    use std::os::unix::ffi::OsStrExt as _;
    let dir = TempDir::new("not-utf8-nested");
    dir.write("src/good.txt", b"abc");
    let bad = dir
        .path()
        .join("src")
        .join(std::ffi::OsStr::from_bytes(b"bad-\xff"));
    if std::fs::write(&bad, b"abc").is_err() {
        return;
    }

    let inventory = take(&default_inventory(), &dir);

    assert!(!inventory.is_complete(), "a name it cannot carry is a gap");
    assert_eq!(paths(&inventory), ["src/good.txt"]);
    assert_eq!(
        inventory.gap(),
        Some(&gap(InventoryGapKind::NameNotUtf8, Some("src")))
    );
}

#[test]
fn a_name_the_root_relative_path_refuses_leaves_the_inventory_incomplete() {
    let dir = TempDir::new("refused-name");
    dir.write("good.txt", b"abc");
    // Legal on unix, refused by `RootRelativePath` (a backslash, and a
    // control character).
    dir.write("back\\slash", b"abc");
    dir.write("line\nbreak/inside.txt", b"abc");

    let inventory = take(&default_inventory(), &dir);

    assert!(!inventory.is_complete(), "a name it cannot carry is a gap");
    assert_eq!(paths(&inventory), ["good.txt"]);
    assert_eq!(
        inventory.gap(),
        Some(&gap(InventoryGapKind::NameRefused, None)),
        "both names sit at the root, so either one is the root's gap"
    );
}

#[test]
fn a_drive_relative_name_at_the_root_is_a_refused_name_of_the_root() {
    let dir = TempDir::new("refused-drive");
    dir.write("good.txt", b"abc");
    // A plain file name on unix; at the root it reads as the
    // drive-relative `C:foo`, which `RootRelativePath` refuses.
    dir.write("C:foo", b"abc");

    let inventory = take(&default_inventory(), &dir);

    assert!(!inventory.is_complete(), "a name it cannot carry is a gap");
    assert_eq!(paths(&inventory), ["good.txt"]);
    assert_eq!(
        inventory.gap(),
        Some(&gap(InventoryGapKind::NameRefused, None))
    );
}

#[test]
fn a_refused_name_below_the_root_is_named_by_its_directory() {
    let dir = TempDir::new("refused-nested");
    dir.write("docs/good.txt", b"abc");
    dir.write("docs/sub/back\\slash", b"abc");

    let inventory = take(&default_inventory(), &dir);

    assert!(!inventory.is_complete(), "a name it cannot carry is a gap");
    assert_eq!(paths(&inventory), ["docs/good.txt"]);
    assert_eq!(
        inventory.gap(),
        Some(&gap(InventoryGapKind::NameRefused, Some("docs/sub"))),
        "the directory is named, never the name it refused"
    );
}

#[test]
fn a_root_that_cannot_be_read_is_an_error_not_an_inventory() {
    let dir = TempDir::new("gone");
    let workspace = dir.workspace();
    std::fs::remove_dir_all(dir.path()).expect("remove the root");

    let result = default_inventory().take(&workspace);

    assert_eq!(result, Err(WorkspaceInventoryError::RootUnreadable));
}

#[test]
fn an_unchanged_tree_is_consistent_and_one_edit_is_reported_as_modified() {
    let dir = TempDir::new("consistency");
    dir.write("AGENTS.md", b"# Agent\n");
    dir.write("src/main.rs", b"fn main() {}\n");
    dir.write("skills/review/SKILL.md", b"# Review\n");
    let inventory = default_inventory();

    let before = take(&inventory, &dir);
    let again = take(&inventory, &dir);
    assert_eq!(before.compare(&again), Consistency::Consistent);

    dir.write("src/main.rs", b"fn main() { println!(\"changed\"); }\n");
    let after = take(&inventory, &dir);
    let Consistency::Changed(changes) = before.compare(&after) else {
        panic!("an edited file must compare as changed");
    };
    assert_eq!(
        changes.modified,
        [RootRelativePath::new("src/main.rs").expect("valid path")]
    );
    assert!(changes.added.is_empty(), "nothing was added: {changes:?}");
    assert!(
        changes.removed.is_empty(),
        "nothing was removed: {changes:?}"
    );
}
