//! The real vault inventory (S4, S5): `FsVaultInventory` over a real
//! directory tree. Every fact here needs a real filesystem: a mode-`000`
//! note, a sparse note, a link left unfollowed, a repository's ignore
//! rules asked of Git. The checks lean on unix permission bits, links and
//! `st_blocks`, so the whole file is unix-only.

#![cfg(unix)]

use std::ffi::OsString;
use std::os::unix::ffi::OsStringExt as _;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use omnifrons_adapters::FsVaultInventory;
use omnifrons_adapters::git_cli::{GitCli, GitCliOptions, GitEnv};
use omnifrons_app::WorkspaceRoot;
use omnifrons_app::vault::{
    VaultInventoryError, VaultInventoryPort as _, VaultListing, VaultRoot, diagnose,
};
use omnifrons_domain::vault::{
    BlockReason, BlockingEntry, Incomplete, MarkdownState, VaultDiagnostic,
};

/// A drop-guard temp tree holding a vault beside a workspace and a work
/// area, with its own `HOME` so Git reads no user configuration.
struct Fixture {
    base: PathBuf,
    root: VaultRoot,
}

impl Fixture {
    fn new(label: &str) -> Self {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let base = std::env::temp_dir().join(format!(
            "omnifrons-vault-inventory-{}-{label}-{n}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&base);
        for dir in ["home", "xdg", "scratch", "ws", "vault"] {
            std::fs::create_dir_all(base.join(dir)).expect("fixture dir");
        }
        let workspace = WorkspaceRoot::new(base.join("ws")).expect("workspace");
        let root =
            VaultRoot::new(&base.join("vault"), &[&workspace], &base.join("area")).expect("vault");
        Self { base, root }
    }

    fn vault(&self) -> PathBuf {
        self.root.path().to_path_buf()
    }

    fn write(&self, relative: &str, bytes: &[u8]) -> PathBuf {
        let path = self.vault().join(relative);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("parent dir");
        std::fs::write(&path, bytes).expect("write");
        path
    }

    fn git(&self, args: &[&str]) {
        let output = Command::new("git")
            .current_dir(self.vault())
            .env("HOME", self.base.join("home"))
            .env("XDG_CONFIG_HOME", self.base.join("xdg"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .args(["-c", "init.defaultBranch=main"])
            .args(args)
            .output()
            .expect("spawn git");
        assert!(
            output.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    fn cli(&self) -> GitCli {
        let mut env = GitEnv::from_process();
        assert!(env.set("HOME", self.base.join("home")));
        assert!(env.set("XDG_CONFIG_HOME", self.base.join("xdg")));
        env.skip_system_config();
        GitCli::locate(GitCliOptions {
            env,
            scratch_root: self.base.join("scratch"),
            ..GitCliOptions::default()
        })
        .expect("git on PATH")
    }

    /// A listing of the vault with Git available.
    fn list(&self) -> VaultListing {
        FsVaultInventory::new(Some(self.cli()))
            .list(&self.root)
            .expect("listing")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn is_root_user() -> bool {
    nix::unistd::Uid::effective().is_root()
}

/// The listing as sorted `(path, state)` pairs.
fn states(listing: &VaultListing) -> Vec<(String, MarkdownState)> {
    let mut pairs: Vec<_> = listing
        .entries
        .iter()
        .map(|entry| (entry.path.as_str().to_owned(), entry.state))
        .collect();
    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    pairs
}

fn local(path: &str) -> (String, MarkdownState) {
    (path.to_owned(), MarkdownState::Local)
}

/// Whether the file at `path` really is sparse on this filesystem.
fn is_sparse(path: &Path) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    let metadata = std::fs::metadata(path).expect("metadata");
    metadata.len() > 0 && metadata.blocks() * 512 < metadata.len()
}

#[test]
fn a_normal_note_is_local() {
    let fixture = Fixture::new("normal");
    fixture.write("note.md", b"# A note\n\nSome text.\n");

    let listing = fixture.list();

    assert_eq!(states(&listing), vec![local("note.md")]);
    assert_eq!(listing.incomplete, None);
}

#[test]
fn an_empty_note_is_local() {
    let fixture = Fixture::new("empty");
    fixture.write("empty.md", b"");

    let listing = fixture.list();

    assert_eq!(states(&listing), vec![local("empty.md")]);
    assert_eq!(listing.incomplete, None);
}

#[test]
fn a_note_that_cannot_be_opened_is_unreadable() {
    if is_root_user() {
        return;
    }
    let fixture = Fixture::new("unreadable");
    let path = fixture.write("locked.md", b"secret text");
    fixture.write("open.md", b"fine");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).expect("chmod");

    let listing = fixture.list();

    assert_eq!(
        states(&listing),
        vec![
            ("locked.md".to_owned(), MarkdownState::Unreadable),
            local("open.md"),
        ]
    );
    assert_eq!(listing.incomplete, None);
}

#[test]
fn a_sparse_note_is_cloud_only() {
    let fixture = Fixture::new("sparse");
    let path = fixture.write("placeholder.md", b"");
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("open")
        .set_len(1_048_576)
        .expect("set_len");
    if !is_sparse(&path) {
        eprintln!("skipped: this filesystem does not keep the file sparse");
        return;
    }

    let listing = fixture.list();

    assert_eq!(
        states(&listing),
        vec![("placeholder.md".to_owned(), MarkdownState::CloudOnly)]
    );
    assert_eq!(listing.incomplete, None);
}

#[test]
fn a_note_with_data_and_a_trailing_hole_is_cloud_only() {
    let fixture = Fixture::new("sparse-tail");
    let path = fixture.write("partial.md", b"head of the note");
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("open")
        .set_len(4_194_304)
        .expect("set_len");
    if !is_sparse(&path) {
        eprintln!("skipped: this filesystem does not keep the file sparse");
        return;
    }

    assert_eq!(
        states(&fixture.list()),
        vec![("partial.md".to_owned(), MarkdownState::CloudOnly)]
    );
}

#[test]
fn only_md_and_markdown_files_are_listed_in_any_case() {
    let fixture = Fixture::new("extensions");
    fixture.write("a.md", b"a");
    fixture.write("b.markdown", b"b");
    fixture.write("c.MD", b"c");
    fixture.write("d.Markdown", b"d");
    fixture.write("e.txt", b"e");
    fixture.write("f.md.bak", b"f");
    fixture.write("g.mdx", b"g");
    fixture.write("README", b"h");
    fixture.write("pic.png", b"i");

    assert_eq!(
        states(&fixture.list()),
        vec![
            local("a.md"),
            local("b.markdown"),
            local("c.MD"),
            local("d.Markdown")
        ]
    );
}

#[test]
fn notes_in_subdirectories_are_named_relative_to_the_vault() {
    let fixture = Fixture::new("nested");
    fixture.write("top.md", b"t");
    fixture.write("a/b/deep.md", b"d");
    fixture.write("a/mid.md", b"m");

    assert_eq!(
        states(&fixture.list()),
        vec![local("a/b/deep.md"), local("a/mid.md"), local("top.md")]
    );
}

#[test]
fn the_obsidian_directory_is_skipped_at_any_depth() {
    let fixture = Fixture::new("obsidian");
    fixture.write("kept.md", b"k");
    fixture.write(".obsidian/plugin-notes.md", b"x");
    fixture.write("sub/.obsidian/more.md", b"y");

    assert_eq!(states(&fixture.list()), vec![local("kept.md")]);
}

#[test]
fn the_git_directory_is_skipped() {
    let fixture = Fixture::new("gitdir");
    fixture.git(&["init", "--quiet"]);
    fixture.write("kept.md", b"k");
    fixture.write(".git/inside.md", b"x");

    let listing = fixture.list();

    assert_eq!(states(&listing), vec![local("kept.md")]);
    assert_eq!(listing.incomplete, None);
}

#[test]
fn a_gitignored_note_and_directory_are_skipped_in_a_git_vault() {
    let fixture = Fixture::new("gitignore");
    fixture.git(&["init", "--quiet"]);
    fixture.write(".gitignore", b"private.md\ndrafts/\n*.tmp.md\n");
    fixture.write("kept.md", b"k");
    fixture.write("private.md", b"p");
    fixture.write("drafts/one.md", b"1");
    fixture.write("sub/scratch.tmp.md", b"s");
    fixture.write("sub/kept-too.md", b"k");

    let listing = fixture.list();

    assert_eq!(
        states(&listing),
        vec![local("kept.md"), local("sub/kept-too.md")]
    );
    assert_eq!(listing.incomplete, None);
}

#[test]
fn an_ignored_cloud_only_note_does_not_block() {
    let fixture = Fixture::new("gitignore-sparse");
    fixture.git(&["init", "--quiet"]);
    fixture.write(".gitignore", b"remote.md\n");
    let path = fixture.write("remote.md", b"");
    std::fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .expect("open")
        .set_len(1_048_576)
        .expect("set_len");

    let listing = fixture.list();

    assert_eq!(states(&listing), Vec::new());
    assert_eq!(
        diagnose(&FsVaultInventory::new(Some(fixture.cli())), &fixture.root),
        Ok(VaultDiagnostic::Clear)
    );
}

#[test]
fn a_tracked_note_is_listed_even_when_a_pattern_matches_it() {
    let fixture = Fixture::new("tracked");
    fixture.git(&["init", "--quiet"]);
    fixture.write("pinned.md", b"p");
    fixture.git(&["add", "pinned.md"]);
    fixture.write(".gitignore", b"pinned.md\n");

    assert_eq!(states(&fixture.list()), vec![local("pinned.md")]);
}

/// Whether a deliberate read of a file under `dir` moves a backdated access
/// time on `dir`'s filesystem. On a `noatime` (or `lazytime`-only) mount a
/// read never does, and a test that watches the access time would pass
/// without proving anything (issue #267). The probe file is removed again.
fn a_read_moves_the_access_time(dir: &Path) -> bool {
    use std::fs::FileTimes;
    use std::io::Read as _;
    use std::time::{Duration, SystemTime};

    let probe = dir.join("atime-probe");
    std::fs::write(&probe, b"probe\n").expect("probe file");
    let year_ago = SystemTime::now() - Duration::from_hours(365 * 24);
    let hour_ago = SystemTime::now() - Duration::from_hours(1);
    std::fs::File::options()
        .write(true)
        .open(&probe)
        .and_then(|file| {
            file.set_times(
                FileTimes::new()
                    .set_accessed(year_ago)
                    .set_modified(hour_ago),
            )
        })
        .expect("set probe times");
    let mut content = String::new();
    std::fs::File::open(&probe)
        .and_then(|mut file| file.read_to_string(&mut content))
        .expect("read probe");
    let after = std::fs::metadata(&probe)
        .and_then(|meta| meta.accessed())
        .expect("probe atime");
    let _ = std::fs::remove_file(&probe);
    after != year_ago
}

/// S4: asking Git for the ignore rules must not read a tracked note's
/// content, or a placeholder filesystem that hydrates on read would
/// download it before `classify` looks at its allocated blocks. `git
/// status` hashes a tracked file whose stat data changed, which reads it.
/// The observable is the note's access time: it is set a year back, so
/// under `relatime` (and `strictatime`) any read moves it. The test first
/// proves a deliberate read moves it on this filesystem and skips, loudly,
/// when it does not (issue #267). `.git/index`
/// would not do, since the status call runs with `GIT_OPTIONAL_LOCKS=0`
/// and leaves the index alone.
#[test]
fn listing_a_git_vault_does_not_read_a_tracked_note() {
    use std::fs::FileTimes;
    use std::time::{Duration, SystemTime};

    let fixture = Fixture::new("no-read");
    if !a_read_moves_the_access_time(&fixture.base.join("scratch")) {
        eprintln!(
            "SKIPPED listing_a_git_vault_does_not_read_a_tracked_note: a read does not move \
             the access time on this filesystem (noatime or lazytime), so the test would \
             prove nothing"
        );
        return;
    }
    fixture.git(&["init", "--quiet"]);
    let note = fixture.write("tracked.md", b"same bytes\n");
    fixture.git(&["add", "tracked.md"]);
    fixture.git(&[
        "-c",
        "user.name=t",
        "-c",
        "user.email=t@example.invalid",
        "commit",
        "--quiet",
        "-m",
        "one",
    ]);
    let year_ago = SystemTime::now() - Duration::from_hours(365 * 24);
    let hour_ago = SystemTime::now() - Duration::from_hours(1);
    // Same content, new stat data: Git must hash the file to be sure.
    std::fs::File::options()
        .write(true)
        .open(&note)
        .and_then(|file| {
            file.set_times(
                FileTimes::new()
                    .set_accessed(year_ago)
                    .set_modified(hour_ago),
            )
        })
        .expect("set times");
    let atime_before = std::fs::metadata(&note)
        .expect("stat")
        .accessed()
        .expect("atime");
    assert_eq!(
        atime_before, year_ago,
        "the fixture could not set the access time"
    );

    let listing = fixture.list();

    assert_eq!(states(&listing), vec![local("tracked.md")]);
    let atime_after = std::fs::metadata(&note)
        .expect("stat")
        .accessed()
        .expect("atime");
    assert_eq!(atime_after, atime_before, "listing read the tracked note");
}

#[test]
fn a_vault_that_is_not_a_repository_applies_no_ignore_rules() {
    let fixture = Fixture::new("no-repo");
    fixture.write(".gitignore", b"private.md\n");
    fixture.write("private.md", b"p");
    fixture.write("kept.md", b"k");

    let listing = FsVaultInventory::new(None)
        .list(&fixture.root)
        .expect("listing");

    assert_eq!(
        states(&listing),
        vec![local("kept.md"), local("private.md")]
    );
}

#[test]
fn a_git_vault_without_git_cannot_be_listed() {
    let fixture = Fixture::new("no-git");
    fixture.git(&["init", "--quiet"]);
    fixture.write("kept.md", b"k");

    assert_eq!(
        FsVaultInventory::new(None).list(&fixture.root),
        Err(VaultInventoryError::IgnoreRulesUnavailable)
    );
}

#[test]
fn a_link_is_neither_followed_nor_listed() {
    let fixture = Fixture::new("links");
    fixture.write("real.md", b"r");
    fixture.write("target-dir/inside.md", b"i");
    let outside = fixture.base.join("outside.md");
    std::fs::write(&outside, b"o").expect("outside note");
    let vault = fixture.vault();
    std::os::unix::fs::symlink(vault.join("real.md"), vault.join("alias.md")).expect("file link");
    std::os::unix::fs::symlink(&outside, vault.join("leak.md")).expect("outside link");
    std::os::unix::fs::symlink(vault.join("target-dir"), vault.join("dir-link"))
        .expect("directory link");
    std::os::unix::fs::symlink(fixture.base.join("missing.md"), vault.join("dangling.md"))
        .expect("dangling link");

    let listing = fixture.list();

    assert_eq!(
        states(&listing),
        vec![local("real.md"), local("target-dir/inside.md")]
    );
    assert_eq!(listing.incomplete, None);
}

#[test]
fn a_walk_past_its_entry_bound_says_so() {
    let fixture = Fixture::new("cap");
    for name in ["a.md", "b.md", "c.md", "d.md", "e.md"] {
        fixture.write(name, b"x");
    }

    let listing = FsVaultInventory::with_max_entries(Some(fixture.cli()), 3)
        .list(&fixture.root)
        .expect("listing");

    assert_eq!(
        states(&listing),
        vec![local("a.md"), local("b.md"), local("c.md")]
    );
    assert_eq!(listing.incomplete, Some(Incomplete::EntryCapReached));
}

#[test]
fn a_subdirectory_past_the_bound_is_walked_in_name_order_and_says_so() {
    let fixture = Fixture::new("cap-subdirectory");
    fixture.write("a.md", b"x");
    for index in (0..10).rev() {
        fixture.write(&format!("sub/n{index}.md"), b"x");
    }

    let listing = FsVaultInventory::with_max_entries(Some(fixture.cli()), 4)
        .list(&fixture.root)
        .expect("listing");

    assert_eq!(
        states(&listing),
        vec![local("a.md"), local("sub/n0.md"), local("sub/n1.md")]
    );
    assert_eq!(listing.incomplete, Some(Incomplete::EntryCapReached));
}

#[test]
fn a_walk_that_ends_exactly_at_its_bound_is_complete() {
    let fixture = Fixture::new("cap-exact");
    for name in ["a.md", "b.md", "c.md"] {
        fixture.write(name, b"x");
    }

    let listing = FsVaultInventory::with_max_entries(Some(fixture.cli()), 3)
        .list(&fixture.root)
        .expect("listing");

    assert_eq!(listing.entries.len(), 3);
    assert_eq!(listing.incomplete, None);
}

#[test]
fn a_directory_that_cannot_be_listed_makes_the_listing_incomplete() {
    if is_root_user() {
        return;
    }
    let fixture = Fixture::new("dir-locked");
    fixture.write("kept.md", b"k");
    let locked = fixture.vault().join("locked");
    std::fs::create_dir(&locked).expect("locked dir");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("chmod");

    let listing = fixture.list();
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).expect("restore");

    assert_eq!(states(&listing), vec![local("kept.md")]);
    assert_eq!(listing.incomplete, Some(Incomplete::DirectoryUnreadable));
}

#[test]
fn a_listable_directory_whose_entries_cannot_be_examined_makes_the_listing_incomplete() {
    if is_root_user() {
        return;
    }
    let fixture = Fixture::new("dir-unsearchable");
    fixture.write("kept.md", b"k");
    fixture.write("unsearchable/hidden.md", b"h");
    let unsearchable = fixture.vault().join("unsearchable");
    // Readable but not searchable: its names list, but every entry's
    // `lstat` fails with a permission error.
    std::fs::set_permissions(&unsearchable, std::fs::Permissions::from_mode(0o444)).expect("chmod");

    let listing = fixture.list();
    std::fs::set_permissions(&unsearchable, std::fs::Permissions::from_mode(0o755))
        .expect("restore");

    assert_eq!(states(&listing), vec![local("kept.md")]);
    assert_eq!(listing.incomplete, Some(Incomplete::DirectoryUnreadable));
}

#[test]
fn a_markdown_name_that_is_not_utf8_makes_the_listing_incomplete() {
    let fixture = Fixture::new("non-utf8");
    fixture.write("kept.md", b"k");
    let mut name = b"bad-\xff".to_vec();
    name.extend_from_slice(b".md");
    let written = std::fs::write(fixture.vault().join(OsString::from_vec(name)), b"x");
    // APFS refuses a name that is not UTF-8 with EILSEQ (92 on macOS), so
    // such a note cannot exist in a vault there and the case has nothing
    // to prove. Any other failure still fails the test.
    if cfg!(target_os = "macos")
        && written
            .as_ref()
            .is_err_and(|error| error.raw_os_error() == Some(92))
    {
        return;
    }
    written.expect("write");

    let listing = fixture.list();

    assert_eq!(states(&listing), vec![local("kept.md")]);
    assert_eq!(listing.incomplete, Some(Incomplete::UnrepresentableName));
}

#[test]
fn a_vault_that_vanished_cannot_be_listed() {
    let fixture = Fixture::new("vanished");
    std::fs::remove_dir_all(fixture.vault()).expect("remove vault");

    assert_eq!(
        FsVaultInventory::new(None).list(&fixture.root),
        Err(VaultInventoryError::RootUnreadable)
    );
}

#[test]
fn diagnose_names_the_notes_that_block() {
    if is_root_user() {
        return;
    }
    let fixture = Fixture::new("diagnose");
    fixture.write("ok.md", b"fine");
    let locked = fixture.write("a-locked.md", b"x");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("chmod");
    let cloud = fixture.write("z-cloud.md", b"");
    std::fs::OpenOptions::new()
        .write(true)
        .open(&cloud)
        .expect("open")
        .set_len(1_048_576)
        .expect("set_len");
    if !is_sparse(&cloud) {
        eprintln!("skipped: this filesystem does not keep the file sparse");
        return;
    }

    let diagnostic =
        diagnose(&FsVaultInventory::new(Some(fixture.cli())), &fixture.root).expect("diagnostic");

    assert_eq!(
        diagnostic,
        VaultDiagnostic::Blocked {
            entries: vec![
                BlockingEntry {
                    path: omnifrons_domain::handoff::manifest::RepoPath::new("a-locked.md")
                        .expect("path"),
                    reason: BlockReason::Unreadable,
                },
                BlockingEntry {
                    path: omnifrons_domain::handoff::manifest::RepoPath::new("z-cloud.md")
                        .expect("path"),
                    reason: BlockReason::CloudOnly,
                },
            ],
            incomplete: None,
        }
    );
}
