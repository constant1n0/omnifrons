//! Parsing one `git status --porcelain=v2 -z` into the facts a candidate
//! preview needs (S2-S4): tracked changes against `HEAD`, untracked,
//! ignored, nested repositories, submodules, and conflicts.

use std::path::Path;

use super::GitCli;
use super::error::GitError;
use super::exec::LISTING_STDOUT_LIMIT;
use super::types::{FileMode, GitPath, ObjectId};

/// How a tracked path's worktree bytes differ from `HEAD`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeKind {
    /// Not in `HEAD`, in the worktree (staged as new).
    Added,
    /// In both, same type, different content or permission bits.
    Modified,
    /// In `HEAD`, not in the worktree (or removed from the index).
    Deleted,
    /// In both, but a different type (file, symlink, submodule).
    TypeChanged,
    /// Neither in `HEAD` nor in the worktree (added to the index, then
    /// deleted from the worktree).
    Unchanged,
}

/// A tracked path whose index or worktree differs from `HEAD`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackedChange {
    pub path: GitPath,
    /// The worktree against `HEAD`, which is what a candidate captures.
    pub kind: ChangeKind,
    /// Git's `X` (index against `HEAD`) and `Y` (worktree against index)
    /// codes, for explaining staging differences.
    pub staged: char,
    pub unstaged: char,
    pub head_mode: FileMode,
    pub index_mode: FileMode,
    pub worktree_mode: FileMode,
    pub head_oid: ObjectId,
    pub index_oid: ObjectId,
}

/// A submodule whose pointer or checkout differs from `HEAD`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubmoduleChange {
    pub path: GitPath,
    /// The checked-out commit differs from the recorded pointer.
    pub commit_changed: bool,
    /// The submodule has modified tracked files.
    pub tracked_changes: bool,
    /// The submodule has untracked files.
    pub untracked_changes: bool,
    pub head_oid: ObjectId,
    pub index_oid: ObjectId,
}

/// An unmerged index entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictedEntry {
    pub path: GitPath,
    /// Git's two-letter unmerged code (`UU`, `AA`, `DU`, ...).
    pub code: String,
}

/// One status snapshot of a worktree.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorktreeStatus {
    pub tracked: Vec<TrackedChange>,
    pub submodules: Vec<SubmoduleChange>,
    pub conflicted: Vec<ConflictedEntry>,
    /// Untracked files, one per file (`--untracked-files=all`).
    pub untracked: Vec<GitPath>,
    /// Untracked directories holding their own repository (Git does not
    /// descend into them), without the trailing `/`.
    pub nested_repositories: Vec<GitPath>,
    /// Ignored paths as Git reports them: a wholly ignored directory once,
    /// with its trailing `/`.
    pub ignored: Vec<GitPath>,
}

impl GitCli {
    /// One `status --porcelain=v2 -z --untracked-files=all
    /// --ignored=matching --no-renames --ignore-submodules=none` of `repo`,
    /// filter drivers neutralized, the index left as it is
    /// (`GIT_OPTIONAL_LOCKS=0`). `--ignore-submodules=none` overrides any
    /// configuration that would hide a dirty submodule.
    ///
    /// # Errors
    /// A failed or unparseable `git status`.
    pub fn status(&self, repo: &Path) -> Result<WorktreeStatus, GitError> {
        let neutralizers = self.filter_neutralizers(repo)?;
        let stdout = self.exec.run_ok(
            self.local("status", repo)
                .args(neutralizers)
                .args([
                    "status",
                    "--porcelain=v2",
                    "-z",
                    "--untracked-files=all",
                    "--ignored=matching",
                    "--no-renames",
                    "--ignore-submodules=none",
                ])
                .stdout_limit(LISTING_STDOUT_LIMIT),
        )?;
        let mut status =
            parse_porcelain_v2(&stdout).map_err(|detail| GitError::malformed("status", detail))?;
        coalesce_index_removals(repo, &mut status);
        Ok(status)
    }
}

impl GitCli {
    /// The untracked paths Git ignores in `repo`: `ls-files --others
    /// --ignored --exclude-standard --directory -z`, a wholly ignored
    /// directory once with its trailing `/`, a tracked path never.
    ///
    /// Unlike [`GitCli::status`], this reads no worktree file's content and
    /// never refreshes or rewrites the index: it walks directories and reads
    /// the ignore files, and does not compare a tracked file's stat data with
    /// the index. That is what a caller needs when it must not trigger a
    /// download on a filesystem that hydrates on read.
    ///
    /// # Errors
    /// A failed `git ls-files`.
    pub fn ignored_untracked(&self, repo: &Path) -> Result<Vec<GitPath>, GitError> {
        let stdout = self.exec.run_ok(
            self.local("ls-files", repo)
                .args([
                    "ls-files",
                    "--others",
                    "--ignored",
                    "--exclude-standard",
                    "--directory",
                    "-z",
                ])
                .stdout_limit(LISTING_STDOUT_LIMIT),
        )?;
        Ok(stdout
            .split(|&b| b == 0)
            .filter(|record| !record.is_empty())
            .map(GitPath::from_bytes)
            .collect())
    }
}

/// A path removed from the index but still in the worktree (after `git rm
/// --cached`) comes as two records: a tracked deletion (the index has no
/// entry, so Git reports no worktree mode) and an untracked file. The
/// worktree holds it, and the worktree is what a candidate captures, so
/// the pair becomes one tracked change of the worktree's content against
/// `HEAD` (its mode read without following a link), and the untracked
/// record goes.
fn coalesce_index_removals(repo: &Path, status: &mut WorktreeStatus) {
    let mut coalesced = Vec::new();
    for change in &mut status.tracked {
        if change.kind != ChangeKind::Deleted || !status.untracked.contains(&change.path) {
            continue;
        }
        let Some(full) = change.path.under(repo) else {
            continue;
        };
        let Some(mode) = worktree_mode(&full, change.head_mode) else {
            continue;
        };
        change.worktree_mode = mode;
        change.kind = change_kind(change.head_mode, mode);
        coalesced.push(change.path.clone());
    }
    status.untracked.retain(|path| !coalesced.contains(path));
}

/// The mode of the file or link at `full`, read without following a
/// link; `None` for anything else or nothing. Without an executable bit
/// to read, a regular file keeps `head`'s executable mode.
fn worktree_mode(full: &Path, head: FileMode) -> Option<FileMode> {
    let meta = std::fs::symlink_metadata(full).ok()?;
    if meta.file_type().is_symlink() {
        return Some(FileMode::SYMLINK);
    }
    if !meta.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = head;
        Some(if meta.permissions().mode() & 0o111 == 0 {
            FileMode::REGULAR
        } else {
            FileMode::EXECUTABLE
        })
    }
    #[cfg(not(unix))]
    {
        Some(if head == FileMode::EXECUTABLE {
            FileMode::EXECUTABLE
        } else {
            FileMode::REGULAR
        })
    }
}

/// Parse `git status --porcelain=v2 -z` output.
fn parse_porcelain_v2(bytes: &[u8]) -> Result<WorktreeStatus, String> {
    let mut status = WorktreeStatus::default();
    for record in bytes.split(|&b| b == 0).filter(|record| !record.is_empty()) {
        let (kind, rest) = record.split_first().ok_or("an empty record")?;
        let rest = rest
            .strip_prefix(b" ")
            .ok_or("no space after the record type")?;
        match kind {
            b'1' => push_changed(&mut status, rest, 8)?,
            b'2' => return Err("a rename record despite --no-renames".to_owned()),
            b'u' => {
                let fields = fields(rest, 10)?;
                status.conflicted.push(ConflictedEntry {
                    path: GitPath::from_bytes(fields[9]),
                    code: String::from_utf8_lossy(fields[0]).into_owned(),
                });
            }
            b'?' => {
                if let Some(directory) = rest.strip_suffix(b"/") {
                    status
                        .nested_repositories
                        .push(GitPath::from_bytes(directory));
                } else {
                    status.untracked.push(GitPath::from_bytes(rest));
                }
            }
            b'!' => status.ignored.push(GitPath::from_bytes(rest)),
            b'#' => {}
            other => return Err(format!("unknown record type {:?}", char::from(*other))),
        }
    }
    Ok(status)
}

/// `rest` split into `count` space-separated fields, the last one taking
/// the remainder (a path may contain spaces).
fn fields(rest: &[u8], count: usize) -> Result<Vec<&[u8]>, String> {
    let fields: Vec<&[u8]> = rest.splitn(count, |&b| b == b' ').collect();
    if fields.len() == count {
        Ok(fields)
    } else {
        Err(format!("expected {count} fields, found {}", fields.len()))
    }
}

/// One ordinary (`1`) entry of `count` fields.
fn push_changed(status: &mut WorktreeStatus, rest: &[u8], count: usize) -> Result<(), String> {
    let fields = fields(rest, count)?;
    let text = |index: usize| String::from_utf8_lossy(fields[index]).into_owned();
    let mode = |index: usize| {
        FileMode::parse_octal(&text(index)).ok_or_else(|| format!("bad mode {}", text(index)))
    };
    let oid = |index: usize| {
        ObjectId::parse(&text(index)).ok_or_else(|| format!("bad object name {}", text(index)))
    };
    let code = text(0);
    let mut codes = code.chars();
    let (staged, unstaged) = (
        codes.next().ok_or("no XY code")?,
        codes.next().ok_or("no Y code")?,
    );
    let path = GitPath::from_bytes(fields[count - 1]);
    let (head_mode, index_mode, worktree_mode) = (mode(2)?, mode(3)?, mode(4)?);
    let (head_oid, index_oid) = (oid(5)?, oid(6)?);
    let submodule = fields[1];
    if submodule.first() == Some(&b'S') {
        let flag = |index: usize| submodule.get(index).is_some_and(|&b| b != b'.');
        status.submodules.push(SubmoduleChange {
            path,
            commit_changed: flag(1),
            tracked_changes: flag(2),
            untracked_changes: flag(3),
            head_oid,
            index_oid,
        });
        return Ok(());
    }
    status.tracked.push(TrackedChange {
        path,
        kind: change_kind(head_mode, worktree_mode),
        staged,
        unstaged,
        head_mode,
        index_mode,
        worktree_mode,
        head_oid,
        index_oid,
    });
    Ok(())
}

/// The worktree against `HEAD`, from the two modes alone: content
/// equality is not checked, so a file edited back to its `HEAD` bytes is
/// still `Modified`, and hashing it yields `HEAD`'s blob.
fn change_kind(head: FileMode, worktree: FileMode) -> ChangeKind {
    match (head.is_absent(), worktree.is_absent()) {
        (true, true) => ChangeKind::Unchanged,
        (true, false) => ChangeKind::Added,
        (false, true) => ChangeKind::Deleted,
        (false, false) if head.type_bits() != worktree.type_bits() => ChangeKind::TypeChanged,
        (false, false) => ChangeKind::Modified,
    }
}
