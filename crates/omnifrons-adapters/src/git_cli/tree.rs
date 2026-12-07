//! Building the candidate tree in a temporary index (S2), committing it,
//! and creating its local ref, create-only.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};

use super::error::{GitError, PathProblem};
use super::exec::{LISTING_STDOUT_LIMIT, ScratchDir};
use super::types::{FileMode, GitPath, ObjectFormat, ObjectId};
use super::{GitCli, checked_ref};

/// How many leading bytes the binary heuristic reads, as Git does.
const BINARY_PROBE: usize = 8000;
/// An LFS pointer is a small text file; anything larger is content.
const LFS_POINTER_MAX: usize = 1024;

/// The author and committer of a handoff commit when the repository has no
/// configured `user.name`/`user.email`: fixed and non-personal, so Git
/// never guesses one from the account and host name. Assumption.
pub const FALLBACK_IDENTITY_NAME: &str = "Omnifrons handoff";
pub const FALLBACK_IDENTITY_EMAIL: &str = "handoff@omnifrons.invalid";

/// What a candidate does with one path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CandidateAction {
    /// Write the path's current worktree bytes (file or symlink).
    Include,
    /// Remove the path from the base tree.
    Delete,
}

/// One selected path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CandidateSelection {
    pub path: GitPath,
    pub action: CandidateAction,
}

/// What [`GitCli::build_candidate_tree`] builds: the base tree with the
/// selections applied.
#[derive(Clone, Copy, Debug)]
pub struct CandidateRequest<'a> {
    pub base: &'a ObjectId,
    pub selections: &'a [CandidateSelection],
    /// A file above this many bytes is refused rather than read.
    pub max_file_bytes: u64,
}

/// One path the candidate wrote, as hashed from the bytes the adapter read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CandidateEntry {
    pub path: GitPath,
    pub mode: FileMode,
    pub oid: ObjectId,
    /// The worktree file's size in bytes, before any end-of-line conversion.
    pub size: u64,
    /// A NUL byte in the first 8000 bytes (Git's own heuristic).
    pub binary: bool,
    /// The bytes start like a Git LFS pointer.
    pub lfs_pointer: bool,
}

/// The immutable candidate tree.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CandidateTree {
    pub base: ObjectId,
    pub tree: ObjectId,
    /// The included paths, in selection order.
    pub written: Vec<CandidateEntry>,
    /// The deleted paths that the base tree had.
    pub deleted: Vec<GitPath>,
}

/// Whose identity a handoff commit carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommitIdentity {
    /// The repository's configured `user.name`/`user.email`.
    Configured,
    /// [`FALLBACK_IDENTITY_NAME`] and [`FALLBACK_IDENTITY_EMAIL`].
    Fallback,
}

/// A created handoff commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HandoffCommit {
    pub commit: ObjectId,
    pub identity: CommitIdentity,
}

/// The result of a create-only ref update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefCreation {
    Created,
    /// The ref already existed and was left as it was.
    AlreadyExists {
        current: Option<ObjectId>,
    },
}

/// The result of deleting a local ref at an expected commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefDeletion {
    Deleted,
    /// The ref was absent or pointed elsewhere; nothing was deleted.
    NotAtExpected {
        current: Option<ObjectId>,
    },
}

/// The result of moving a local ref from an expected commit to another.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RefMovement {
    Moved,
    /// The ref was absent or pointed elsewhere; it was left as it was.
    NotAtExpected {
        current: Option<ObjectId>,
    },
}

/// Whether `bytes` start like a Git LFS pointer file (the current or the
/// pre-release `version` line) and are small enough to be one.
#[must_use]
pub fn looks_like_lfs_pointer(bytes: &[u8]) -> bool {
    bytes.len() < LFS_POINTER_MAX
        && (bytes.starts_with(b"version https://git-lfs.github.com/spec/")
            || bytes.starts_with(b"version https://hawser.github.com/spec/"))
}

fn refuse(path: &GitPath, problem: PathProblem) -> GitError {
    GitError::UnsupportedPath {
        path: path.clone(),
        problem,
    }
}

fn format_of(oid: &ObjectId) -> ObjectFormat {
    if oid.as_str().len() == ObjectFormat::Sha256.hex_len() {
        ObjectFormat::Sha256
    } else {
        ObjectFormat::Sha1
    }
}

/// Every selection of `request` checked, in order, before any Git call: a
/// safe path, named once (a path twice would give a tree that contradicts
/// [`CandidateTree::written`]), and for an include a file or symbolic link
/// within the byte limit, judged from its metadata. The bytes are read,
/// and checked again, only when the path's turn comes.
fn check_selections(repo: &Path, request: &CandidateRequest<'_>) -> Result<(), GitError> {
    let mut seen = BTreeSet::new();
    for selection in request.selections {
        let path = &selection.path;
        if !path.is_safe_relative() {
            return Err(refuse(path, PathProblem::Unsafe));
        }
        if !seen.insert(path.as_bytes()) {
            return Err(GitError::invalid(
                "candidate",
                format!("path {path} selected more than once"),
            ));
        }
        if selection.action == CandidateAction::Include {
            let (_, meta) = locate_worktree_path(repo, path)?;
            if !meta.file_type().is_symlink() {
                if !meta.is_file() {
                    return Err(refuse(path, PathProblem::NotAFileOrSymlink));
                }
                if meta.len() > request.max_file_bytes {
                    return Err(refuse(path, PathProblem::TooLarge));
                }
            }
        }
    }
    Ok(())
}

/// Whether `path`, or a directory above it, is a submodule pointer among
/// `base_modes`: writing it would replace the submodule.
fn under_gitlink(base_modes: &BTreeMap<Vec<u8>, FileMode>, path: &GitPath) -> bool {
    let bytes = path.as_bytes();
    let prefixes = bytes
        .iter()
        .enumerate()
        .filter(|&(_, &b)| b == b'/')
        .map(|(end, _)| &bytes[..end]);
    prefixes
        .chain(std::iter::once(bytes))
        .any(|prefix| base_modes.get(prefix).is_some_and(|mode| mode.is_gitlink()))
}

/// `path` under `repo` and its own metadata (a symbolic link is not
/// followed); a symbolic link or a non-directory above it is refused.
fn locate_worktree_path(
    repo: &Path,
    path: &GitPath,
) -> Result<(PathBuf, std::fs::Metadata), GitError> {
    let full = path
        .under(repo)
        .ok_or_else(|| refuse(path, PathProblem::Unsafe))?;
    let bytes = path.as_bytes();
    for (end, _) in bytes.iter().enumerate().filter(|&(_, &b)| b == b'/') {
        let parent = GitPath::from_bytes(&bytes[..end]);
        let parent = parent
            .under(repo)
            .ok_or_else(|| refuse(path, PathProblem::Unsafe))?;
        match std::fs::symlink_metadata(&parent) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(refuse(path, PathProblem::BehindSymlink));
            }
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Err(refuse(path, PathProblem::Missing)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(refuse(path, PathProblem::Missing));
            }
            Err(error) => return Err(GitError::io("candidate", &error)),
        }
    }
    let meta = match std::fs::symlink_metadata(&full) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(refuse(path, PathProblem::Missing));
        }
        Err(error) => return Err(GitError::io("candidate", &error)),
    };
    Ok((full, meta))
}

/// Read `path` under `repo` without following a symbolic link anywhere on
/// the way: a symlinked parent is refused, a symlink itself is read as its
/// target text.
///
/// On Unix every step is taken through a directory handle anchored at
/// `repo`: each parent is opened with `openat(O_DIRECTORY | O_NOFOLLOW)`
/// relative to the one before, and the final component is examined
/// (`fstatat`, no follow) and read (`readlinkat`, or `openat` with
/// `O_NOFOLLOW`) relative to its parent's handle. A parent swapped for a
/// symbolic link while the build runs cannot redirect the read: the open
/// of that component fails, or the handle already held still names the
/// directory that was there.
#[cfg(unix)]
fn read_worktree_path(
    repo: &Path,
    path: &GitPath,
    max_bytes: u64,
) -> Result<(FileMode, Vec<u8>), GitError> {
    use std::os::fd::OwnedFd;
    use std::os::unix::ffi::{OsStrExt, OsStringExt};

    use nix::errno::Errno;
    use nix::fcntl::{AtFlags, OFlag, open, openat, readlinkat};
    use nix::sys::stat::{Mode, SFlag, fstatat};

    if !path.is_safe_relative() {
        return Err(refuse(path, PathProblem::Unsafe));
    }
    let io = |errno: Errno| GitError::io("candidate", &std::io::Error::from(errno));
    let kind_of = |dir: &OwnedFd, name: &std::ffi::OsStr| {
        fstatat(dir, name, AtFlags::AT_SYMLINK_NOFOLLOW)
            .map(|stat| stat.st_mode & SFlag::S_IFMT.bits())
    };
    let components: Vec<&[u8]> = path.as_bytes().split(|&b| b == b'/').collect();
    let (name, parents) = components
        .split_last()
        .ok_or_else(|| refuse(path, PathProblem::Unsafe))?;
    let name = std::ffi::OsStr::from_bytes(name);
    let mut dir = open(
        repo,
        OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_CLOEXEC,
        Mode::empty(),
    )
    .map_err(io)?;
    for parent in parents {
        let parent = std::ffi::OsStr::from_bytes(parent);
        let flags = OFlag::O_RDONLY | OFlag::O_DIRECTORY | OFlag::O_NOFOLLOW | OFlag::O_CLOEXEC;
        dir = match openat(&dir, parent, flags, Mode::empty()) {
            Ok(child) => child,
            Err(Errno::ENOENT) => return Err(refuse(path, PathProblem::Missing)),
            Err(errno @ (Errno::ELOOP | Errno::ENOTDIR)) => {
                return Err(match kind_of(&dir, parent) {
                    Ok(kind) if kind == SFlag::S_IFLNK.bits() => {
                        refuse(path, PathProblem::BehindSymlink)
                    }
                    Ok(_) | Err(Errno::ENOENT) => refuse(path, PathProblem::Missing),
                    Err(_) => io(errno),
                });
            }
            Err(errno) => return Err(io(errno)),
        };
    }
    let kind = match kind_of(&dir, name) {
        Ok(kind) => kind,
        Err(Errno::ENOENT) => return Err(refuse(path, PathProblem::Missing)),
        Err(errno) => return Err(io(errno)),
    };
    if kind == SFlag::S_IFLNK.bits() {
        let target = readlinkat(&dir, name).map_err(io)?;
        return Ok((FileMode::SYMLINK, target.into_vec()));
    }
    if kind != SFlag::S_IFREG.bits() {
        return Err(refuse(path, PathProblem::NotAFileOrSymlink));
    }
    let flags = OFlag::O_RDONLY | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK | OFlag::O_CLOEXEC;
    let file = match openat(&dir, name, flags, Mode::empty()) {
        Ok(fd) => std::fs::File::from(fd),
        // It became a link (or went) after it was seen as a file.
        Err(Errno::ELOOP) => return Err(refuse(path, PathProblem::NotAFileOrSymlink)),
        Err(Errno::ENOENT) => return Err(refuse(path, PathProblem::Missing)),
        Err(errno) => return Err(io(errno)),
    };
    read_opened(path, file, max_bytes)
}

/// Read `path` under `repo` without following a symbolic link anywhere on
/// the way: a symlinked parent is refused, a symlink itself is read as its
/// target text.
///
/// On Windows the parents are checked by path and the file is then opened
/// by its full path: `std` has no directory-relative open there, so a
/// parent swapped for a link (or a junction) between the check and the
/// open can redirect the read. This is the disclosed residual of the
/// threat model's Git section (A6, a same-user process), not a claim.
#[cfg(not(unix))]
fn read_worktree_path(
    repo: &Path,
    path: &GitPath,
    max_bytes: u64,
) -> Result<(FileMode, Vec<u8>), GitError> {
    let (full, meta) = locate_worktree_path(repo, path)?;
    if meta.file_type().is_symlink() {
        let target =
            std::fs::read_link(&full).map_err(|error| GitError::io("candidate", &error))?;
        return Ok((FileMode::SYMLINK, link_bytes(&target)));
    }
    if !meta.is_file() {
        return Err(refuse(path, PathProblem::NotAFileOrSymlink));
    }
    let file = std::fs::File::open(&full).map_err(|error| GitError::io("candidate", &error))?;
    read_opened(path, file, max_bytes)
}

/// The bytes of the opened `file` (it must still be a regular file), at
/// most `max_bytes` of them, and its mode.
fn read_opened(
    path: &GitPath,
    file: std::fs::File,
    max_bytes: u64,
) -> Result<(FileMode, Vec<u8>), GitError> {
    let opened = file
        .metadata()
        .map_err(|error| GitError::io("candidate", &error))?;
    if !opened.is_file() {
        return Err(refuse(path, PathProblem::NotAFileOrSymlink));
    }
    let mut content = Vec::new();
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut content)
        .map_err(|error| GitError::io("candidate", &error))?;
    if content.len() as u64 > max_bytes {
        return Err(refuse(path, PathProblem::TooLarge));
    }
    Ok((regular_mode(&opened), content))
}

#[cfg(unix)]
fn regular_mode(meta: &std::fs::Metadata) -> FileMode {
    use std::os::unix::fs::PermissionsExt;
    if meta.permissions().mode() & 0o111 == 0 {
        FileMode::REGULAR
    } else {
        FileMode::EXECUTABLE
    }
}

/// Without an executable bit to read, a path keeps the base's executable
/// mode (see [`GitCli::build_candidate_tree`]); this is the default.
#[cfg(not(unix))]
fn regular_mode(_meta: &std::fs::Metadata) -> FileMode {
    FileMode::REGULAR
}

#[cfg(not(unix))]
fn link_bytes(target: &Path) -> Vec<u8> {
    target.to_string_lossy().replace('\\', "/").into_bytes()
}

/// What `check-attr` says about the selected paths (see
/// [`GitCli::path_attributes`]).
#[derive(Default)]
struct PathAttributes {
    filtered: BTreeSet<Vec<u8>>,
    encoded: BTreeSet<Vec<u8>>,
}

impl GitCli {
    /// Build the candidate tree for `request` in a temporary index:
    /// `read-tree <base>`, then each included path's worktree bytes (read
    /// by the adapter, never through a symbolic link) hashed as a blob, and
    /// each deletion, through `update-index -z --index-info`, then
    /// `write-tree`.
    ///
    /// A regular file is stored as `git add` would store it, but with no
    /// external program: Git's own conversion applies (`core.autocrlf`,
    /// `core.eol`, the `text` and `eol` attributes, `working-tree-encoding`,
    /// `ident`). A path with a `filter` attribute (Git LFS, for one) is
    /// stored as the raw worktree bytes and its clean filter never runs; a
    /// symbolic link is stored as its raw link bytes. The attributes are
    /// the worktree's, read through one `git check-attr` for the selection. The user's index,
    /// `HEAD`, and branch are not touched; no ref is created; the temporary
    /// index is removed. On a system without an executable bit, a path
    /// keeps the base's executable mode.
    ///
    /// Every selection is checked before any Git call (see
    /// `check_selections`). The files are then read and hashed one at a
    /// time, each buffer dropped before the next file is read, so memory
    /// holds one file, never the whole selection.
    ///
    /// # Errors
    /// A refused path ([`GitError::UnsupportedPath`]), a path selected more
    /// than once ([`GitError::InvalidArgument`]), or a failed Git call.
    pub fn build_candidate_tree(
        &self,
        repo: &Path,
        request: &CandidateRequest<'_>,
    ) -> Result<CandidateTree, GitError> {
        check_selections(repo, request)?;
        let scratch = ScratchDir::create(&self.scratch_root, "index")
            .map_err(|error| GitError::io("candidate", &error))?;
        let index: OsString = scratch.path().join("index").into_os_string();
        let indexed = |operation| {
            self.local(operation, repo)
                .env("GIT_INDEX_FILE", index.clone())
        };
        self.exec
            .run_ok(indexed("read-tree").args(["read-tree", request.base.as_str()]))?;
        let base_modes = self.staged_modes(indexed("ls-files"))?;
        let includes = request
            .selections
            .iter()
            .filter(|s| s.action == CandidateAction::Include)
            .map(|s| &s.path);
        if let Some(path) = includes.clone().find(|p| under_gitlink(&base_modes, p)) {
            return Err(refuse(path, PathProblem::Gitlink));
        }
        let selected: Vec<&GitPath> = includes.collect();
        let attributes = self.path_attributes(repo, &selected)?;
        // Read only when some path is converted; the port's `status` has
        // already refused a repository whose driver names `-c` cannot
        // express, before any candidate build.
        let mut neutralizers: Option<Vec<OsString>> = None;
        let mut index_info = Vec::new();
        let mut written = Vec::new();
        for path in selected {
            let (read_mode, bytes) = read_worktree_path(repo, path, request.max_file_bytes)?;
            let mode = if cfg!(unix) || read_mode.is_symlink() {
                read_mode
            } else {
                base_modes
                    .get(path.as_bytes())
                    .copied()
                    .filter(|m| m.is_regular())
                    .unwrap_or(read_mode)
            };
            let size = bytes.len() as u64;
            let binary = bytes[..bytes.len().min(BINARY_PROBE)].contains(&0);
            let lfs_pointer = looks_like_lfs_pointer(&bytes);
            // The buffer moves into the call and is gone before the next read.
            let convert = (!mode.is_symlink() && !attributes.filtered.contains(path.as_bytes()))
                .then_some(path);
            let oid = match convert {
                Some(path) => {
                    let drivers = match &neutralizers {
                        Some(drivers) => drivers,
                        None => neutralizers.insert(self.filter_neutralizers(repo)?),
                    };
                    let encoded = attributes.encoded.contains(path.as_bytes());
                    self.hash_blob(repo, bytes, Some((path, encoded)), drivers)?
                }
                None => self.hash_blob(repo, bytes, None, &[])?,
            };
            index_info.extend_from_slice(format!("{mode} {oid}\t").as_bytes());
            index_info.extend_from_slice(path.as_bytes());
            index_info.push(0);
            written.push(CandidateEntry {
                path: path.clone(),
                mode,
                oid,
                size,
                binary,
                lfs_pointer,
            });
        }
        let zero = ObjectId::zero(format_of(request.base));
        let mut deleted = Vec::new();
        for selection in request
            .selections
            .iter()
            .filter(|s| s.action == CandidateAction::Delete)
        {
            if base_modes.contains_key(selection.path.as_bytes()) {
                index_info.extend_from_slice(format!("0 {zero}\t").as_bytes());
                index_info.extend_from_slice(selection.path.as_bytes());
                index_info.push(0);
                deleted.push(selection.path.clone());
            }
        }
        if !index_info.is_empty() {
            self.exec.run_ok(
                indexed("update-index")
                    .args(["update-index", "-z", "--index-info"])
                    .stdin(index_info),
            )?;
        }
        let stdout = self.exec.run_ok(indexed("write-tree").arg("write-tree"))?;
        let tree = ObjectId::parse(String::from_utf8_lossy(&stdout).trim())
            .ok_or_else(|| GitError::malformed("write-tree", "object name"))?;
        drop(scratch);
        Ok(CandidateTree {
            base: request.base.clone(),
            tree,
            written,
            deleted,
        })
    }

    /// Write `bytes` as a blob.
    ///
    /// With `convert` (a repository-relative path that has no `filter`
    /// attribute, and whether it has a `working-tree-encoding`), Git
    /// converts the line endings and encoding as `git add` would for that
    /// path (`hash-object -w --path=<path> --stdin`); `core.safecrlf=false`
    /// keeps an irreversible conversion from aborting the call.
    /// `neutralizers` turn every configured filter driver into a no-op, so
    /// no external program runs even when `check-attr` reports a driver
    /// literally named `unspecified` or `unset` like an absent attribute.
    /// Only a path with a `working-tree-encoding` falls back to the raw
    /// bytes when the conversion fails (an encoding Git cannot convert,
    /// stored as its worktree bytes); for any other path a failing call is a
    /// [`GitError`]. Without `convert` the bytes are stored exactly as
    /// given (`--no-filters`: no clean filter, no conversion), which is
    /// also the case for a path that is not valid UTF-8.
    fn hash_blob(
        &self,
        repo: &Path,
        bytes: Vec<u8>,
        convert: Option<(&GitPath, bool)>,
        neutralizers: &[OsString],
    ) -> Result<ObjectId, GitError> {
        // A path that is not UTF-8 cannot be named to Git portably; it is
        // stored raw.
        let converted = convert.and_then(|(path, encoded)| path.to_str().map(|p| (p, encoded)));
        if let Some((path, encoded)) = converted {
            // The buffer is cloned for the retry only when a raw fallback
            // is allowed.
            let retry = encoded.then(|| bytes.clone());
            let finished = self.exec.run(
                self.local("hash-object", repo)
                    .args(neutralizers)
                    .args(["-c", "core.safecrlf=false", "hash-object", "-w"])
                    .arg(format!("--path={path}"))
                    .args(["-t", "blob", "--stdin"])
                    .stdin(bytes),
            )?;
            if finished.success() {
                return Self::parse_blob_id(&finished.stdout);
            }
            let Some(raw) = retry else {
                return Err(finished.into_failure());
            };
            return self.hash_raw(repo, raw);
        }
        self.hash_raw(repo, bytes)
    }

    fn hash_raw(&self, repo: &Path, bytes: Vec<u8>) -> Result<ObjectId, GitError> {
        let stdout = self.exec.run_ok(
            self.local("hash-object", repo)
                .args(["hash-object", "-w", "--no-filters"])
                .args(["-t", "blob", "--stdin"])
                .stdin(bytes),
        )?;
        Self::parse_blob_id(&stdout)
    }

    fn parse_blob_id(stdout: &[u8]) -> Result<ObjectId, GitError> {
        ObjectId::parse(String::from_utf8_lossy(stdout).trim())
            .ok_or_else(|| GitError::malformed("hash-object", "object name"))
    }

    /// The attributes of `paths` that candidate building depends on (one
    /// `check-attr -z --stdin filter working-tree-encoding` call): which
    /// have a `filter` set to anything but unspecified or unset (such a
    /// path is never converted, because converting it would run the
    /// filter), and which have a `working-tree-encoding` set (the only
    /// ones that may fall back to raw bytes).
    fn path_attributes(&self, repo: &Path, paths: &[&GitPath]) -> Result<PathAttributes, GitError> {
        let mut stdin = Vec::new();
        for path in paths {
            stdin.extend_from_slice(path.as_bytes());
            stdin.push(0);
        }
        let mut found = PathAttributes::default();
        if stdin.is_empty() {
            return Ok(found);
        }
        let stdout = self.exec.run_ok(
            self.local("check-attr", repo)
                .args([
                    "check-attr",
                    "-z",
                    "--stdin",
                    "filter",
                    "working-tree-encoding",
                ])
                .stdin(stdin)
                .stdout_limit(LISTING_STDOUT_LIMIT),
        )?;
        let mut fields = stdout.split(|&b| b == 0);
        while let Some(path) = fields.next() {
            if path.is_empty() {
                break;
            }
            let (Some(name), Some(value)) = (fields.next(), fields.next()) else {
                return Err(GitError::malformed("check-attr", "truncated record"));
            };
            if value == b"unspecified" || value == b"unset" {
                continue;
            }
            match name {
                b"filter" => found.filtered.insert(path.to_vec()),
                b"working-tree-encoding" => found.encoded.insert(path.to_vec()),
                _ => return Err(GitError::malformed("check-attr", "unexpected attribute")),
            };
        }
        Ok(found)
    }

    /// Every stage-0 path of the index `call` names, with its mode.
    fn staged_modes(
        &self,
        call: super::exec::Call<'_>,
    ) -> Result<BTreeMap<Vec<u8>, FileMode>, GitError> {
        let stdout = self.exec.run_ok(
            call.args(["ls-files", "--stage", "-z"])
                .stdout_limit(LISTING_STDOUT_LIMIT),
        )?;
        let mut modes = BTreeMap::new();
        for record in stdout
            .split(|&b| b == 0)
            .filter(|record| !record.is_empty())
        {
            let tab = record
                .iter()
                .position(|&b| b == b'\t')
                .ok_or_else(|| GitError::malformed("ls-files", "no tab"))?;
            let meta = String::from_utf8_lossy(&record[..tab]);
            let mode = meta
                .split(' ')
                .next()
                .and_then(FileMode::parse_octal)
                .ok_or_else(|| GitError::malformed("ls-files", meta.to_string()))?;
            modes.insert(record[tab + 1..].to_vec(), mode);
        }
        Ok(modes)
    }

    /// Create a commit of `tree` parented to `base` (`commit-tree
    /// --no-gpg-sign -F -`, so a configured signing program never runs).
    /// The identity is the repository's configured `user.name`/`user.email`
    /// (read with `user.useConfigOnly`, so Git never guesses one from the
    /// account and host), or else [`FALLBACK_IDENTITY_NAME`] and
    /// [`FALLBACK_IDENTITY_EMAIL`].
    ///
    /// # Errors
    /// A failed Git call.
    pub fn create_commit(
        &self,
        repo: &Path,
        tree: &ObjectId,
        base: &ObjectId,
        message: &str,
    ) -> Result<HandoffCommit, GitError> {
        let configured = ["GIT_AUTHOR_IDENT", "GIT_COMMITTER_IDENT"]
            .iter()
            .try_fold(true, |all, ident| {
                let finished = self.exec.run(self.local("var", repo).args([
                    "-c",
                    "user.useConfigOnly=true",
                    "var",
                    ident,
                ]))?;
                Ok::<_, GitError>(all && finished.success())
            })?;
        let mut call = self
            .local("commit-tree", repo)
            .args(["-c", "user.useConfigOnly=true"]);
        if !configured {
            for (key, value) in [
                ("GIT_AUTHOR_NAME", FALLBACK_IDENTITY_NAME),
                ("GIT_AUTHOR_EMAIL", FALLBACK_IDENTITY_EMAIL),
                ("GIT_COMMITTER_NAME", FALLBACK_IDENTITY_NAME),
                ("GIT_COMMITTER_EMAIL", FALLBACK_IDENTITY_EMAIL),
            ] {
                call = call.env(key, value);
            }
        }
        let stdout = self.exec.run_ok(
            call.args([
                "commit-tree",
                "--no-gpg-sign",
                "-p",
                base.as_str(),
                "-F",
                "-",
                tree.as_str(),
            ])
            .stdin(message.as_bytes().to_vec()),
        )?;
        let commit = ObjectId::parse(String::from_utf8_lossy(&stdout).trim())
            .ok_or_else(|| GitError::malformed("commit-tree", "object name"))?;
        let identity = if configured {
            CommitIdentity::Configured
        } else {
            CommitIdentity::Fallback
        };
        Ok(HandoffCommit { commit, identity })
    }

    /// Create `refname` at `commit` only if it does not exist yet
    /// (`update-ref --no-deref <ref> <commit> <zero>`).
    ///
    /// # Errors
    /// A refused ref name or a failed Git call.
    pub fn create_ref(
        &self,
        repo: &Path,
        refname: &str,
        commit: &ObjectId,
    ) -> Result<RefCreation, GitError> {
        checked_ref("update-ref", refname)?;
        let zero = ObjectId::zero(format_of(commit));
        let finished = self.exec.run(self.local("update-ref", repo).args([
            "update-ref",
            "--no-deref",
            refname,
            commit.as_str(),
            zero.as_str(),
        ]))?;
        if finished.success() {
            return Ok(RefCreation::Created);
        }
        match self.resolve_ref(repo, refname)? {
            Some(current) => Ok(RefCreation::AlreadyExists {
                current: Some(current),
            }),
            None => Err(finished.into_failure()),
        }
    }

    /// Delete `refname` only if it points at `expected`
    /// (`update-ref -d --no-deref <ref> <expected>`).
    ///
    /// # Errors
    /// A refused ref name or a failed Git call.
    pub fn delete_ref(
        &self,
        repo: &Path,
        refname: &str,
        expected: &ObjectId,
    ) -> Result<RefDeletion, GitError> {
        checked_ref("update-ref", refname)?;
        let finished = self.exec.run(self.local("update-ref", repo).args([
            "update-ref",
            "-d",
            "--no-deref",
            refname,
            expected.as_str(),
        ]))?;
        if finished.success() {
            return Ok(RefDeletion::Deleted);
        }
        match self.resolve_ref(repo, refname)? {
            Some(current) if &current == expected => Err(finished.into_failure()),
            current => Ok(RefDeletion::NotAtExpected { current }),
        }
    }

    /// Move `refname` to `new` only if it points at `expected`
    /// (`update-ref --no-deref <ref> <new> <expected>`), in one atomic
    /// update.
    ///
    /// # Errors
    /// A refused ref name or a failed Git call.
    pub fn move_ref(
        &self,
        repo: &Path,
        refname: &str,
        new: &ObjectId,
        expected: &ObjectId,
    ) -> Result<RefMovement, GitError> {
        checked_ref("update-ref", refname)?;
        let finished = self.exec.run(self.local("update-ref", repo).args([
            "update-ref",
            "--no-deref",
            refname,
            new.as_str(),
            expected.as_str(),
        ]))?;
        if finished.success() {
            return Ok(RefMovement::Moved);
        }
        match self.resolve_ref(repo, refname)? {
            Some(current) if &current == expected => Err(finished.into_failure()),
            current => Ok(RefMovement::NotAtExpected { current }),
        }
    }

    /// Every local ref under `prefix` (`refs/omnifrons/handoffs/`, say),
    /// with the object it points at, sorted by name.
    ///
    /// # Errors
    /// A refused prefix or a failed Git call.
    pub fn list_refs(
        &self,
        repo: &Path,
        prefix: &str,
    ) -> Result<Vec<(String, ObjectId)>, GitError> {
        checked_ref("for-each-ref", prefix.trim_end_matches('/'))?;
        let stdout = self.exec.run_ok(
            self.local("for-each-ref", repo)
                .args(["for-each-ref", "--format=%(objectname) %(refname)", prefix])
                .stdout_limit(LISTING_STDOUT_LIMIT),
        )?;
        String::from_utf8_lossy(&stdout)
            .lines()
            .map(|line| {
                let (oid, name) = line
                    .split_once(' ')
                    .ok_or_else(|| GitError::malformed("for-each-ref", line.to_owned()))?;
                let oid = ObjectId::parse(oid)
                    .ok_or_else(|| GitError::malformed("for-each-ref", line.to_owned()))?;
                Ok((name.to_owned(), oid))
            })
            .collect()
    }

    /// The object `refname` points at, unpeeled, or `None`.
    fn resolve_ref(&self, repo: &Path, refname: &str) -> Result<Option<ObjectId>, GitError> {
        let finished = self.exec.run(self.local("rev-parse", repo).args([
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            refname,
        ]))?;
        match finished.code {
            Some(0) => Ok(ObjectId::parse(&finished.stdout_text())),
            Some(1) => Ok(None),
            _ => Err(finished.into_failure()),
        }
    }
}
