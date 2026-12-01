//! Read-only repository facts: `HEAD`, branch, upstream, remote URLs,
//! root commits (S9), divergent state (S2), trees, commits, attributes.

use std::path::{Path, PathBuf};

use super::error::GitError;
use super::exec::{COMMIT_STDOUT_LIMIT, LISTING_STDOUT_LIMIT};
use super::types::{FileMode, GitPath, ObjectFormat, ObjectId, RemoteUrl};
use super::{GitCli, not_an_option};

/// A Git operation in progress, or index state, that blocks a handoff.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DivergentState {
    Merge,
    Rebase,
    CherryPick,
    Revert,
    Bisect,
    /// The index holds unmerged entries.
    ConflictedIndex,
}

/// Every fetch and push URL of a remote, in Git's order, after
/// `url.*.insteadOf` and `pushInsteadOf` rewriting. Neither list is empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteUrls {
    /// Every `url`; a fetch or `ls-remote` goes to the first.
    pub fetch: Vec<RemoteUrl>,
    /// Every URL `git push <remote>` goes to: the `pushurl`s, or else the
    /// `url`s as Git rewrites them for a push.
    pub push: Vec<RemoteUrl>,
}

/// What a handoff's preconditions read from a repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryFacts {
    /// The worktree root Git resolved (it searches upward, so a caller
    /// compares this with the project root it meant).
    pub top_level: PathBuf,
    /// The Git directory, absolute: `<top_level>/.git` for an ordinary
    /// checkout; elsewhere when a `.git` file redirects (a linked
    /// worktree, a submodule checkout, `--separate-git-dir`).
    pub git_dir: PathBuf,
    /// The common directory (objects, refs, config), absolute: the Git
    /// directory itself except in a linked worktree.
    pub common_dir: PathBuf,
    pub object_format: ObjectFormat,
    /// A shallow clone's root commits are its shallow boundary, not the
    /// project's real roots.
    pub shallow: bool,
    /// `HEAD`'s commit, or `None` on an unborn branch.
    pub head: Option<ObjectId>,
    /// The checked-out branch's full ref name, `None` when detached.
    pub branch: Option<String>,
    /// The name of the remote the branch's upstream lives on.
    pub upstream_remote: Option<String>,
    /// That remote's URLs.
    pub upstream_urls: Option<RemoteUrls>,
    /// Every parentless commit reachable from `HEAD`, sorted.
    pub root_commits: Vec<ObjectId>,
    /// Operations in progress and conflicted index state, sorted.
    pub divergent: Vec<DivergentState>,
}

/// A commit's tree and parents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitInfo {
    pub tree: ObjectId,
    pub parents: Vec<ObjectId>,
}

/// One entry of a recursive tree listing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeEntry {
    pub path: GitPath,
    pub mode: FileMode,
    pub oid: ObjectId,
    /// The blob's size; `None` for a submodule pointer.
    pub size: Option<u64>,
}

/// One attribute's state for a path (`git check-attr`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttrValue {
    Unspecified,
    Set,
    Unset,
    Value(String),
}

/// The requested attributes of one path, in request order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PathAttributes {
    pub path: GitPath,
    pub values: Vec<(String, AttrValue)>,
}

impl GitCli {
    /// The facts of `repo` a handoff's preconditions and project identity
    /// need.
    ///
    /// # Errors
    /// A failed or unparseable Git call.
    pub fn repository_facts(&self, repo: &Path) -> Result<RepositoryFacts, GitError> {
        const STATE_PATHS: [(&str, DivergentState); 6] = [
            ("MERGE_HEAD", DivergentState::Merge),
            ("rebase-merge", DivergentState::Rebase),
            ("rebase-apply", DivergentState::Rebase),
            ("CHERRY_PICK_HEAD", DivergentState::CherryPick),
            ("REVERT_HEAD", DivergentState::Revert),
            ("BISECT_LOG", DivergentState::Bisect),
        ];
        let mut call = self.local("facts", repo).args([
            "rev-parse",
            "--show-toplevel",
            "--is-shallow-repository",
            "--show-object-format",
            "--absolute-git-dir",
            "--git-common-dir",
        ]);
        for (name, _) in STATE_PATHS {
            call = call.args(["--git-path", name]);
        }
        let stdout = self.exec.run_ok(call)?;
        let text = String::from_utf8_lossy(&stdout);
        let lines: Vec<&str> = text.lines().collect();
        if lines.len() != 5 + STATE_PATHS.len() {
            return Err(GitError::malformed(
                "facts",
                format!("{} rev-parse lines", lines.len()),
            ));
        }
        let object_format = match lines[2] {
            "sha1" => ObjectFormat::Sha1,
            "sha256" => ObjectFormat::Sha256,
            other => {
                return Err(GitError::malformed(
                    "facts",
                    format!("object format {other}"),
                ));
            }
        };
        // `--git-common-dir` may print a path relative to `repo`.
        let common_dir = repo.join(lines[4]);
        let mut divergent: Vec<DivergentState> = STATE_PATHS
            .iter()
            .zip(&lines[5..])
            .filter(|(_, path)| repo.join(path).exists())
            .map(|((_, state), _)| *state)
            .collect();
        let unmerged = self.exec.run_ok(
            self.local("ls-files", repo)
                .args(["ls-files", "--unmerged", "-z"])
                .stdout_limit(LISTING_STDOUT_LIMIT),
        )?;
        if !unmerged.is_empty() {
            divergent.push(DivergentState::ConflictedIndex);
        }
        divergent.sort();
        divergent.dedup();
        let head = self.resolve_commit(repo, "HEAD")?;
        let (branch, upstream_remote) = self.branch_and_upstream(repo)?;
        let upstream_urls = match &upstream_remote {
            Some(remote) => Some(self.remote_urls(repo, remote)?),
            None => None,
        };
        let root_commits = match head {
            Some(_) => self.root_commits(repo)?,
            None => Vec::new(),
        };
        Ok(RepositoryFacts {
            top_level: PathBuf::from(lines[0]),
            git_dir: PathBuf::from(lines[3]),
            common_dir,
            object_format,
            shallow: lines[1] == "true",
            head,
            branch,
            upstream_remote,
            upstream_urls,
            root_commits,
            divergent,
        })
    }

    /// The root of every worktree registered to `repo`'s repository, in
    /// Git's order (`worktree list --porcelain`): the main checkout (a
    /// bare repository's directory instead) first, then each linked
    /// worktree, one whose directory is gone included. Absolute, as Git
    /// prints them, not resolved.
    ///
    /// # Errors
    /// A failed or unparseable Git call.
    pub fn worktree_roots(&self, repo: &Path) -> Result<Vec<PathBuf>, GitError> {
        // `-z` (Git 2.36) ends each line in a NUL, so a root may hold any
        // byte; an older Git ends it in a newline.
        let nul = self.version.at_least((2, 36, 0));
        let mut call = self
            .local("worktree list", repo)
            .args(["worktree", "list", "--porcelain"]);
        if nul {
            call = call.arg("-z");
        }
        let stdout = self.exec.run_ok(call.stdout_limit(LISTING_STDOUT_LIMIT))?;
        worktree_roots(&stdout, if nul { b'\0' } else { b'\n' })
    }
}

impl GitCli {
    /// The checked-out branch's full ref name (`None` when detached) and
    /// the name of the remote its upstream lives on.
    fn branch_and_upstream(
        &self,
        repo: &Path,
    ) -> Result<(Option<String>, Option<String>), GitError> {
        let symbolic = self.exec.run(self.local("symbolic-ref", repo).args([
            "symbolic-ref",
            "--quiet",
            "HEAD",
        ]))?;
        let branch = match symbolic.code {
            Some(0) => symbolic.stdout_text(),
            Some(1) => return Ok((None, None)),
            _ => return Err(symbolic.into_failure()),
        };
        let stdout = self.exec.run_ok(self.local("for-each-ref", repo).args([
            "for-each-ref",
            "--format=%(upstream:remotename)",
            branch.as_str(),
        ]))?;
        let upstream = String::from_utf8_lossy(&stdout).trim().to_owned();
        Ok((Some(branch), Some(upstream).filter(|name| !name.is_empty())))
    }

    /// Every parentless commit reachable from `HEAD`, sorted.
    fn root_commits(&self, repo: &Path) -> Result<Vec<ObjectId>, GitError> {
        let stdout = self.exec.run_ok(self.local("rev-list", repo).args([
            "rev-list",
            "--max-parents=0",
            "HEAD",
        ]))?;
        let mut roots = String::from_utf8_lossy(&stdout)
            .lines()
            .map(|line| parse_oid("rev-list", line))
            .collect::<Result<Vec<_>, _>>()?;
        roots.sort();
        Ok(roots)
    }
}

impl GitCli {
    /// Every fetch and push URL of `remote` (a name, or a URL or path), as
    /// Git would use them after `insteadOf`/`pushInsteadOf` rewriting
    /// (`remote get-url --all`, and with `--push`): `git push <remote>`
    /// goes to each push URL, so a policy must see them all. Nothing is
    /// sent to the remote.
    ///
    /// # Errors
    /// A refused remote, or a failed Git call.
    pub fn remote_urls(&self, repo: &Path, remote: &str) -> Result<RemoteUrls, GitError> {
        not_an_option("remote urls", "remote", remote)?;
        let fetch = self.exec.run(
            self.local("remote urls", repo)
                .args(["remote", "get-url", "--all", remote]),
        )?;
        if !fetch.success() {
            // Not a configured remote: a URL or path used directly is the
            // one URL a fetch and a push use.
            let direct = self.exec.run_ok(self.local("remote urls", repo).args([
                "ls-remote",
                "--get-url",
                remote,
            ]))?;
            let url = RemoteUrl::new(String::from_utf8_lossy(&direct).trim_end().to_owned());
            return Ok(RemoteUrls {
                fetch: vec![url.clone()],
                push: vec![url],
            });
        }
        let push = self.exec.run_ok(
            self.local("remote urls", repo)
                .args(["remote", "get-url", "--push", "--all", remote]),
        )?;
        Ok(RemoteUrls {
            fetch: url_lines(&fetch.stdout),
            push: url_lines(&push),
        })
    }

    /// The commit `revision` names, or `None` when it names none.
    ///
    /// # Errors
    /// A refused revision, or a failed Git call.
    pub fn resolve_commit(
        &self,
        repo: &Path,
        revision: &str,
    ) -> Result<Option<ObjectId>, GitError> {
        not_an_option("resolve", "revision", revision)?;
        let finished = self.exec.run(self.local("resolve", repo).args([
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &format!("{revision}^{{commit}}"),
        ]))?;
        match finished.code {
            Some(0) => parse_oid("resolve", &finished.stdout_text()).map(Some),
            Some(1) => Ok(None),
            _ => Err(finished.into_failure()),
        }
    }

    /// `commit`'s tree and parents (`cat-file commit`).
    ///
    /// # Errors
    /// A failed Git call (no such commit included).
    pub fn commit_info(&self, repo: &Path, commit: &ObjectId) -> Result<CommitInfo, GitError> {
        let stdout = self.exec.run_ok(
            self.local("commit info", repo)
                .args(["cat-file", "commit", commit.as_str()])
                .stdout_limit(COMMIT_STDOUT_LIMIT),
        )?;
        let text = String::from_utf8_lossy(&stdout);
        let mut tree = None;
        let mut parents = Vec::new();
        for line in text.lines().take_while(|line| !line.is_empty()) {
            if let Some(oid) = line.strip_prefix("tree ") {
                tree = Some(parse_oid("commit info", oid)?);
            } else if let Some(oid) = line.strip_prefix("parent ") {
                parents.push(parse_oid("commit info", oid)?);
            }
        }
        let tree = tree.ok_or_else(|| GitError::malformed("commit info", "no tree header"))?;
        Ok(CommitInfo { tree, parents })
    }

    /// Every entry of `treeish`, recursively (`ls-tree -r -l -z
    /// --full-tree`), in Git's order.
    ///
    /// # Errors
    /// A failed or unparseable Git call.
    pub fn tree_entries(
        &self,
        repo: &Path,
        treeish: &ObjectId,
    ) -> Result<Vec<TreeEntry>, GitError> {
        let stdout = self.exec.run_ok(
            self.local("ls-tree", repo)
                .args(["ls-tree", "-r", "-l", "-z", "--full-tree", treeish.as_str()])
                .stdout_limit(LISTING_STDOUT_LIMIT),
        )?;
        let mut entries = Vec::new();
        for record in stdout
            .split(|&b| b == 0)
            .filter(|record| !record.is_empty())
        {
            let tab = record
                .iter()
                .position(|&b| b == b'\t')
                .ok_or_else(|| GitError::malformed("ls-tree", "no tab"))?;
            let meta = String::from_utf8_lossy(&record[..tab]);
            let fields: Vec<&str> = meta.split_whitespace().collect();
            let [mode, _kind, oid, size] = fields[..] else {
                return Err(GitError::malformed("ls-tree", meta.into_owned()));
            };
            entries.push(TreeEntry {
                path: GitPath::from_bytes(&record[tab + 1..]),
                mode: FileMode::parse_octal(mode)
                    .ok_or_else(|| GitError::malformed("ls-tree", format!("mode {mode}")))?,
                oid: parse_oid("ls-tree", oid)?,
                size: size.parse().ok(),
            });
        }
        Ok(entries)
    }

    /// The bytes of blob `oid`, refused when larger than `max_bytes`.
    ///
    /// # Errors
    /// A failed Git call, or [`GitError::InvalidArgument`] for a blob over
    /// the limit.
    pub fn read_blob(
        &self,
        repo: &Path,
        oid: &ObjectId,
        max_bytes: u64,
    ) -> Result<Vec<u8>, GitError> {
        let size = self.exec.run_ok(self.local("cat-file", repo).args([
            "cat-file",
            "-s",
            oid.as_str(),
        ]))?;
        let size: u64 = String::from_utf8_lossy(&size)
            .trim()
            .parse()
            .map_err(|_| GitError::malformed("cat-file", "size"))?;
        if size > max_bytes {
            return Err(GitError::invalid(
                "cat-file",
                format!("blob of {size} bytes over {max_bytes}"),
            ));
        }
        self.exec.run_ok(
            self.local("cat-file", repo)
                .args(["cat-file", "blob", oid.as_str()])
                .stdout_limit(usize::try_from(size).unwrap_or(usize::MAX)),
        )
    }

    /// Whether `ancestor` is reachable from `descendant`.
    ///
    /// # Errors
    /// A failed Git call (an unknown commit included).
    pub fn is_ancestor(
        &self,
        repo: &Path,
        ancestor: &ObjectId,
        descendant: &ObjectId,
    ) -> Result<bool, GitError> {
        let finished = self.exec.run(self.local("merge-base", repo).args([
            "merge-base",
            "--is-ancestor",
            ancestor.as_str(),
            descendant.as_str(),
        ]))?;
        match finished.code {
            Some(0) => Ok(true),
            Some(1) => Ok(false),
            _ => Err(finished.into_failure()),
        }
    }

    /// The `attributes` (`filter`, `diff`, ...) of each of `paths`, read
    /// from the worktree's `.gitattributes` (`check-attr -z --stdin`), in
    /// request order.
    ///
    /// # Errors
    /// A refused attribute name, or a failed or unparseable Git call.
    pub fn check_attributes(
        &self,
        repo: &Path,
        attributes: &[&str],
        paths: &[GitPath],
    ) -> Result<Vec<PathAttributes>, GitError> {
        for attribute in attributes {
            let plain = attribute
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
            if !plain {
                return Err(GitError::invalid(
                    "check-attr",
                    format!("attribute {attribute:?}"),
                ));
            }
            not_an_option("check-attr", "attribute", attribute)?;
        }
        if attributes.is_empty() || paths.is_empty() {
            return Ok(paths
                .iter()
                .map(|path| PathAttributes {
                    path: path.clone(),
                    values: Vec::new(),
                })
                .collect());
        }
        let mut stdin = Vec::new();
        for path in paths {
            stdin.extend_from_slice(path.as_bytes());
            stdin.push(0);
        }
        let stdout = self.exec.run_ok(
            self.local("check-attr", repo)
                .args(["check-attr", "-z", "--stdin"])
                .args(attributes.iter().copied())
                .stdin(stdin)
                .stdout_limit(LISTING_STDOUT_LIMIT),
        )?;
        let fields: Vec<&[u8]> = stdout.split(|&b| b == 0).collect();
        let mut result: Vec<PathAttributes> = Vec::with_capacity(paths.len());
        for [path, name, info] in fields.as_chunks::<3>().0 {
            let path = GitPath::from_bytes(*path);
            let name = String::from_utf8_lossy(name).into_owned();
            let value = match *info {
                b"unspecified" => AttrValue::Unspecified,
                b"set" => AttrValue::Set,
                b"unset" => AttrValue::Unset,
                other => AttrValue::Value(String::from_utf8_lossy(other).into_owned()),
            };
            match result.last_mut() {
                Some(last) if last.path == path && last.values.len() < attributes.len() => {
                    last.values.push((name, value));
                }
                _ => result.push(PathAttributes {
                    path,
                    values: vec![(name, value)],
                }),
            }
        }
        if result.len() != paths.len() {
            return Err(GitError::malformed(
                "check-attr",
                format!("{} of {} paths", result.len(), paths.len()),
            ));
        }
        Ok(result)
    }
}

/// One URL per line, as `remote get-url --all` prints them (never none:
/// an empty output is one empty URL, which a policy refuses). A URL with
/// an embedded newline reads as two, each held to the policy; the first
/// still carries the scheme, user and host Git uses.
fn url_lines(stdout: &[u8]) -> Vec<RemoteUrl> {
    let text = String::from_utf8_lossy(stdout);
    let text = text.strip_suffix('\n').unwrap_or(&text);
    text.split('\n')
        .map(|line| RemoteUrl::new(line.to_owned()))
        .collect()
}

fn parse_oid(operation: &'static str, text: &str) -> Result<ObjectId, GitError> {
    ObjectId::parse(text.trim())
        .ok_or_else(|| GitError::malformed(operation, format!("object name {text:?}")))
}

/// The roots in `worktree list --porcelain` output whose lines end in
/// `terminator`: each record's `worktree <path>` line. With newline ends
/// (Git before 2.36) a root holding a newline would split into lines of
/// its own, so a line that is not an attribute such a Git prints is
/// refused, never skipped; with NUL ends an attribute a later Git adds is
/// skipped. A relative root, or none at all, is refused.
fn worktree_roots(stdout: &[u8], terminator: u8) -> Result<Vec<PathBuf>, GitError> {
    const OPERATION: &str = "worktree list";
    const ATTRIBUTES: [&[u8]; 6] = [
        b"HEAD",
        b"branch",
        b"detached",
        b"bare",
        b"locked",
        b"prunable",
    ];
    let mut roots = Vec::new();
    for line in stdout.split(|&byte| byte == terminator) {
        // Git for Windows before 2.36 may end a line in CRLF.
        let line = match line.strip_suffix(b"\r") {
            Some(stripped) if cfg!(windows) && terminator == b'\n' => stripped,
            _ => line,
        };
        if line.is_empty() {
            continue;
        }
        if let Some(root) = line.strip_prefix(b"worktree ") {
            // Its bytes on Unix; UTF-8, as Git for Windows writes it,
            // elsewhere.
            #[cfg(unix)]
            let root = {
                use std::os::unix::ffi::OsStrExt as _;
                PathBuf::from(std::ffi::OsStr::from_bytes(root))
            };
            #[cfg(not(unix))]
            let root = std::str::from_utf8(root)
                .map(PathBuf::from)
                .map_err(|_| GitError::malformed(OPERATION, "a root that is not UTF-8"))?;
            if !root.is_absolute() {
                return Err(GitError::malformed(OPERATION, "a relative worktree root"));
            }
            roots.push(root);
            continue;
        }
        let keyword = line.split(|&byte| byte == b' ').next().unwrap_or(line);
        if terminator == b'\n' && !ATTRIBUTES.contains(&keyword) {
            return Err(GitError::malformed(OPERATION, "an unexpected line"));
        }
    }
    if roots.is_empty() {
        return Err(GitError::malformed(OPERATION, "no worktree"));
    }
    Ok(roots)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::worktree_roots;

    fn root(text: &str) -> PathBuf {
        let root = if cfg!(windows) {
            format!("C:{text}")
        } else {
            text.to_owned()
        };
        PathBuf::from(root)
    }

    #[test]
    fn worktree_roots_are_read_from_either_line_end() {
        let (main, linked) = (root("/w/main"), root("/w/linked"));
        let records = |end: &str| {
            [
                format!("worktree {}", main.display()),
                "HEAD 1111111111111111111111111111111111111111".into(),
                "branch refs/heads/main".into(),
                String::new(),
                format!("worktree {}", linked.display()),
                "HEAD 2222222222222222222222222222222222222222".into(),
                "detached".into(),
                "locked".into(),
                "prunable gitdir file points to non-existent location".into(),
                String::new(),
            ]
            .join(end)
                + end
        };
        let expected = vec![main.clone(), linked.clone()];
        assert_eq!(
            worktree_roots(records("\0").as_bytes(), b'\0'),
            Ok(expected.clone())
        );
        assert_eq!(
            worktree_roots(records("\n").as_bytes(), b'\n'),
            Ok(expected)
        );
    }

    /// Without `-z` a root holding a newline splits into a line Git
    /// never prints: refused rather than read as a shorter root. With
    /// `-z` the same root reads whole, and a later Git's attribute is
    /// skipped.
    #[test]
    fn an_unexpected_line_is_refused_only_without_nul_ends() {
        let split = format!(
            "worktree {}\nnew\nHEAD 1\ndetached\n\n",
            root("/w/a").display()
        );
        assert!(worktree_roots(split.as_bytes(), b'\n').is_err());
        let whole = format!(
            "worktree {}\nnew\0HEAD 1\0future x\0\0",
            root("/w/a").display()
        );
        assert_eq!(
            worktree_roots(whole.as_bytes(), b'\0'),
            Ok(vec![PathBuf::from(format!(
                "{}\nnew",
                root("/w/a").display()
            ))])
        );
        for bad in ["worktree relative\0\0", "HEAD 1\0\0", ""] {
            assert!(worktree_roots(bad.as_bytes(), b'\0').is_err(), "{bad:?}");
        }
    }
}
